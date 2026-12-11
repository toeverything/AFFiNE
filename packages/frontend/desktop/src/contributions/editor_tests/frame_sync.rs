//! Frame-sync regression tests for desktop contributions: same-entity in-place document switches,
//! mid-frame editor remounts, lazy `LiveDirectory` render-path caching, cross-frame visibility
//! flips, `is_pane_readonly_fast` parity, and stale editor unbinding.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{AccountAccess, HostKind, WorkspaceSession, remote::RemoteWorkspace};
use affine_store::{AccountScope, CanonicalOrigin, directory::DocMode};
use ui_tokens::ThemeMode;

use super::*;
use crate::{
    WorkspaceKind,
    cloud::{CloudBinding, DesktopCloudAccount},
    doc_store::PendingUpdates,
    split_view::{DesktopRoute, DocViewMode},
};

fn sample_action(id: &'static str) -> HostAction {
    HostAction {
        id,
        label: "Sample Action",
        description: "Neutral sample action",
        group: "Sample",
        icon: "edit",
        keywords: &["sample"],
        show_label: true,
        accent: false,
        icon_svg: None,
    }
}

fn bind_cloud_for_test(
    shell: &mut DesktopShellView,
    origin: &str,
    user_id: &str,
    remote_id: &str,
    read_only: bool,
) -> AccountScope {
    let account = AccountScope {
        origin: CanonicalOrigin::parse(origin).expect("valid origin"),
        user_id: user_id.to_owned(),
    };
    let ws_id = shell.state.store.active_workspace().id.clone();
    let idx = shell.state.store.active_workspace_idx;
    shell.state.store.workspaces[idx].kind = WorkspaceKind::Cloud;
    let sess = WorkspaceSession::new(
        remote_id,
        user_id,
        1,
        HostKind::Native,
        "frame-sync-test",
        origin,
        1,
    )
    .expect("workspace session");
    shell
        .cloud
        .access
        .insert(account.clone(), AccountAccess::Active);
    shell.cloud.accounts.insert(
        account.clone(),
        DesktopCloudAccount {
            profile: None,
            workspaces: vec![RemoteWorkspace {
                id: remote_id.to_owned(),
                name: "Cloud".into(),
                read_only,
            }],
        },
    );
    shell.cloud.session_epochs.insert(account.clone(), 1);
    shell.cloud.binding = Some(CloudBinding {
        scope: account.clone(),
        remote_id: remote_id.to_owned(),
        shell_id: ws_id,
        session: Arc::new(Mutex::new(sess)),
        editor_updates: PendingUpdates::default(),
        doc_id: None,
        collaborators: Vec::new(),
    });
    account
}

#[test]
fn same_entity_in_place_doc_switch_rebinds_and_evaluates_shows_on_first_frame() {
    let ui = Ui::new();
    let shows_calls = Rc::new(Cell::new(0usize));
    let shows_calls_cb = shows_calls.clone();

    let (pane_id, doc_b, editor_before, old_gen) = ui.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            let editors = slots.editors();
            let calls = shows_calls_cb.clone();
            slots.add_editor_action(EditorAction {
                action: sample_action("contrib.inplace.one"),
                format_toolbar: true,
                slash_menu: true,
                empty_paragraph: false,
                edgeless_selection: false,
                code_block_toolbar: false,
                image_block_toolbar: false,
                visible: Some(Rc::new(move |scope, cx| {
                    calls.set(calls.get() + 1);
                    editors.for_doc(scope, cx).is_some()
                })),
                run: Rc::new(|_, _| None),
            });
        });
        let pane_id = shell.state.split.panes[0].id;
        let doc_a = shell.state.split.panes[0]
            .active_route()
            .doc_id()
            .expect("doc_a")
            .to_owned();
        let doc_b = shell
            .state
            .store
            .visible_docs()
            .into_iter()
            .find(|doc| doc.id != doc_a)
            .map(|doc| doc.id.clone())
            .expect("doc_b");
        let _rendering = shell.rendering_contributions();
        shell.sync_contributions(cx);
        shell.connect_editor_actions(pane_id, cx);
        let editor = shell.editor_host.pane_entity(pane_id).expect("editor");
        assert!(editor.read(cx).has_host_action_handler());
        let old_gen = editor.read(cx).page_generation();

        // Route points to `doc_b`, while the mounted `PlaygroundView` still holds `doc_a`.
        let nav_scope = shell.state.current_scope();
        shell.state.split.panes[0].navigate(nav_scope, DesktopRoute::Doc(doc_b.clone()), None);

        // Start of frame: `sync_contributions` runs while editor still shows `doc_a` (`gen_a`),
        // so `editors.for_doc(doc_b)` returns `None` and the action hides.
        shows_calls.set(0);
        shell.sync_contributions(cx);
        assert_eq!(shows_calls.get(), 1);
        assert!(!editor.read(cx).has_host_action_handler());
        assert!(editor.read(cx).host_actions().format_toolbar.is_empty());

        (pane_id, doc_b, editor, old_gen)
    });

    // Mid-frame: `ensure_pane_editor` reuses the SAME `Entity<PlaygroundView>` in place for
    // `doc_b`, advancing `page_generation` while keeping `EntityId` identical.
    ui.shell(|shell, _, cx| {
        let _rendering = shell.rendering_contributions();
        let mode = shell.state.split.panes[0].active_mode();
        let tab = shell.state.split.panes[0].active_tab().id;
        let readonly = shell.is_pane_readonly_fast(pane_id, tab, &doc_b);
        let mounted = shell
            .editor_host
            .ensure_pane_editor(
                pane_id,
                &doc_b,
                mode,
                shell.state.theme,
                readonly,
                0.0,
                0.0,
                640.0,
                720.0,
                &mut shell.state.store,
                cx,
            )
            .expect("reused editor");
        assert_eq!(
            mounted.entity_id(),
            editor_before.entity_id(),
            "same-workspace doc switch must reuse the existing PlaygroundView entity"
        );
        assert_ne!(
            mounted.read(cx).page_generation(),
            old_gen,
            "in-place doc switch must advance page_generation"
        );

        // Same frame: `connect_editor_actions` MUST detect the generation change, re-evaluate
        // `shows()` (where `for_doc(doc_b)` now returns `Some`), and bind `doc_b` on frame 1.
        shows_calls.set(0);
        shell.connect_editor_actions(pane_id, cx);
        assert_eq!(
            shows_calls.get(),
            1,
            "connect_editor_actions must re-evaluate shows() after in-place doc switch"
        );
        assert!(
            mounted.read(cx).has_host_action_handler(),
            "doc_b must receive host actions on the very first frame"
        );
        assert_eq!(mounted.read(cx).host_actions().format_toolbar.len(), 1);
    });
}

#[test]
fn mid_frame_remounted_editor_entity_rebinds_and_clears_old_editor() {
    let ui = Ui::new();
    let shows_calls = Rc::new(Cell::new(0usize));
    let shows_calls_cb = shows_calls.clone();

    ui.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            let calls = shows_calls_cb.clone();
            slots.add_editor_action(EditorAction {
                action: sample_action("contrib.remount.one"),
                format_toolbar: true,
                slash_menu: false,
                empty_paragraph: false,
                edgeless_selection: false,
                code_block_toolbar: false,
                image_block_toolbar: false,
                visible: Some(Rc::new(move |_, _| {
                    calls.set(calls.get() + 1);
                    true
                })),
                run: Rc::new(|_, _| None),
            });
        });
        let pane_id = shell.state.split.panes[0].id;
        let old_editor = shell.editor_host.pane_entity(pane_id).expect("old editor");
        shell.sync_contributions(cx);
        assert!(old_editor.read(cx).has_host_action_handler());

        // Mid-frame: drop old entity from `editor_host` and mount a brand-new entity.
        shows_calls.set(0);
        shell.editor_host.retain_panes(&[], cx);
        let doc_id = shell.state.split.panes[0]
            .active_route()
            .doc_id()
            .expect("doc")
            .to_owned();
        let mode = shell.state.split.panes[0].active_mode();
        let new_editor = shell
            .editor_host
            .ensure_pane_editor(
                pane_id,
                &doc_id,
                mode,
                shell.state.theme,
                false,
                0.0,
                0.0,
                640.0,
                720.0,
                &mut shell.state.store,
                cx,
            )
            .expect("new editor");
        assert_ne!(new_editor.entity_id(), old_editor.entity_id());

        shell.connect_editor_actions(pane_id, cx);
        assert_eq!(shows_calls.get(), 1);
        assert!(new_editor.read(cx).has_host_action_handler());
        assert!(!old_editor.read(cx).has_host_action_handler());
        assert!(old_editor.read(cx).host_actions().format_toolbar.is_empty());
    });
}

#[test]
fn lazy_live_directory_skips_rebuilds_until_first_use_and_serves_render_cache() {
    let ui = Ui::new();
    let dir_slot: Rc<RefCell<Option<ShellDocDirectory>>> = Rc::default();
    let dir_cb = dir_slot.clone();

    ui.shell(|shell, _, cx| {
        // Before `doc_directory()` is called, meta_rev changes leave `LiveDirectory` untouched.
        let doc1 =
            shell
                .state
                .store
                .create_doc("Lazy Pre-Use", DocMode::Page, None, 1_700_000_000_000);
        shell.sync_contributions(cx);
        assert_eq!(shell.contributions.live_directory.borrow().meta_rev, None);
        assert!(shell.contributions.live_directory.borrow().docs.is_empty());

        // First `doc_directory()` call synchronously populates `LiveDirectory` immediately.
        shell.configure_for_test(|slots| {
            *dir_cb.borrow_mut() = Some(slots.doc_directory());
        });
        let rev1 = shell.state.store.derived.meta_rev;
        assert_eq!(
            shell.contributions.live_directory.borrow().meta_rev,
            Some(rev1)
        );
        let dir = dir_slot.borrow().clone().expect("directory handle");
        let scope = shell.doc_scope("");

        // True render-path check: inside `rendering_contributions()`, `list_docs` reads the
        // `LiveDirectory` cache directly without touching `shell.read(cx)`.
        {
            let _rendering = shell.rendering_contributions();
            let cached_docs = dir.list_docs(&scope, cx);
            assert!(
                cached_docs.iter().any(|entry| entry.doc_id == doc1),
                "render-path cache must already contain doc1 right after first doc_directory() call"
            );
        }

        // Even with zero other contributions registered, subsequent `meta_rev` bumps keep
        // updating `LiveDirectory`.
        let doc2 =
            shell
                .state
                .store
                .create_doc("Lazy Post-Use", DocMode::Page, None, 1_700_000_001_000);
        let rev2 = shell.state.store.derived.meta_rev;
        assert_ne!(rev2, rev1);
        shell.sync_contributions(cx);
        assert_eq!(
            shell.contributions.live_directory.borrow().meta_rev,
            Some(rev2)
        );
        {
            let _rendering = shell.rendering_contributions();
            let cached_docs = dir.list_docs(&scope, cx);
            assert!(cached_docs.iter().any(|entry| entry.doc_id == doc1));
            assert!(cached_docs.iter().any(|entry| entry.doc_id == doc2));
        }
    });
}

#[test]
fn external_visibility_flip_updates_host_actions_across_frames() {
    let ui = Ui::new();
    let allow_b = Rc::new(Cell::new(true));
    let allow_b_cb = allow_b.clone();

    ui.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_editor_action(EditorAction {
                action: sample_action("contrib.flip.a"),
                format_toolbar: true,
                slash_menu: false,
                empty_paragraph: false,
                edgeless_selection: false,
                code_block_toolbar: false,
                image_block_toolbar: false,
                visible: Some(Rc::new(|_, _| true)),
                run: Rc::new(|_, _| None),
            });
            let flag = allow_b_cb.clone();
            slots.add_editor_action(EditorAction {
                action: sample_action("contrib.flip.b"),
                format_toolbar: true,
                slash_menu: false,
                empty_paragraph: false,
                edgeless_selection: false,
                code_block_toolbar: false,
                image_block_toolbar: false,
                visible: Some(Rc::new(move |_, _| flag.get())),
                run: Rc::new(|_, _| None),
            });
        });
        let pane_id = shell.state.split.panes[0].id;
        let editor = shell.editor_host.pane_entity(pane_id).expect("editor");

        for (flag, expected_len) in [(true, 2), (false, 1), (true, 2)] {
            allow_b.set(flag);
            shell.sync_contributions_for_frame(cx);
            assert_eq!(
                editor.read(cx).host_actions().format_toolbar.len(),
                expected_len,
                "format_toolbar count mismatch for allow_b={flag}"
            );
        }
    });
}

#[test]
fn is_pane_readonly_fast_matches_is_pane_readonly_and_unbinds_stale_editors() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-11");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    window.request_frame();
    platform.run_until_parked();

    let (pane_a, pane_b, doc_a) = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.configure_for_test(|slots| {
                    slots.add_editor_action(EditorAction {
                        action: sample_action("contrib.unbind.one"),
                        format_toolbar: true,
                        slash_menu: true,
                        empty_paragraph: false,
                        edgeless_selection: false,
                        code_block_toolbar: false,
                        image_block_toolbar: false,
                        visible: Some(Rc::new(|_, _| true)),
                        run: Rc::new(|_, _| None),
                    });
                });
                let doc_a = shell.state.split.panes[0]
                    .active_route()
                    .doc_id()
                    .expect("doc_a")
                    .to_owned();
                let scope = shell.state.current_scope();
                // Open the SAME document in pane B to test per-pane lock isolation.
                shell.state.split.open_in_split(
                    scope,
                    DesktopRoute::Doc(doc_a.clone()),
                    DocViewMode::Page,
                );
                cx.notify();
                (
                    shell.state.split.panes[0].id,
                    shell.state.split.panes[1].id,
                    doc_a,
                )
            })
            .expect("setup split")
    });
    window.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let tab_a = shell.state.split.panes[0].active_tab().id;
                let tab_b = shell.state.split.panes[1].active_tab().id;
                let editor_a = shell.editor_host.pane_entity(pane_a).expect("editor a");
                let editor_b = shell.editor_host.pane_entity(pane_b).expect("editor b");

                let assert_parity = |shell: &DesktopShellView, label: &str| {
                    for (pane, tab) in [(pane_a, tab_a), (pane_b, tab_b)] {
                        let expected = shell.is_pane_readonly(pane, tab, &doc_a)
                            || shell.state.store.is_readonly_sqlite();
                        let actual = shell.is_pane_readonly_fast(pane, tab, &doc_a);
                        assert_eq!(actual, expected, "readonly parity failed for {label}");
                    }
                };

                // 1. Writable local baseline.
                assert_parity(shell, "local writable");
                shell.sync_contributions_for_frame(cx);
                assert!(editor_a.read(cx).has_host_action_handler());
                assert!(editor_b.read(cx).has_host_action_handler());

                // 2. Lock pane A only (same doc in pane B stays writable).
                assert!(shell.toggle_pane_lock(pane_a, tab_a, &doc_a));
                assert_parity(shell, "pane A locked, pane B unlocked");
                assert!(shell.is_pane_readonly_fast(pane_a, tab_a, &doc_a));
                assert!(!shell.is_pane_readonly_fast(pane_b, tab_b, &doc_a));
                shell.sync_contributions_for_frame(cx);
                assert!(!editor_a.read(cx).has_host_action_handler());
                assert!(editor_b.read(cx).has_host_action_handler());
                assert!(!shell.toggle_pane_lock(pane_a, tab_a, &doc_a));
                assert_parity(shell, "pane A unlocked");

                // 3. Trash / restore doc A.
                shell.state.store.trash_doc(&doc_a, 1_700_000_002_000);
                assert_parity(shell, "doc trashed");
                shell.sync_contributions_for_frame(cx);
                assert!(!editor_a.read(cx).has_host_action_handler());
                assert!(!editor_b.read(cx).has_host_action_handler());
                shell.state.store.restore_doc(&doc_a, 1_700_000_003_000);
                assert_parity(shell, "doc restored");
                shell.sync_contributions_for_frame(cx);
                assert!(editor_a.read(cx).has_host_action_handler());

                // 4. Cloud writable + sibling read-only/sealed/fenced workspace under same account.
                let acct = bind_cloud_for_test(
                    shell,
                    "https://cloud.example.com/",
                    "user-1",
                    "ws-active",
                    false,
                );
                shell
                    .cloud
                    .accounts
                    .get_mut(&acct)
                    .expect("account")
                    .workspaces
                    .push(RemoteWorkspace {
                        id: "ws-other".into(),
                        name: "Other".into(),
                        read_only: true,
                    });
                shell
                    .cloud
                    .workspace_access
                    .insert((acct.clone(), "ws-other".into()), AccountAccess::Sealed);
                shell
                    .cloud
                    .set_workspace_write_fenced(acct.clone(), "ws-other".into(), true);
                assert_parity(shell, "cloud active writable with sibling sealed/fenced");
                assert!(!shell.is_pane_readonly_fast(pane_a, tab_a, &doc_a));

                // 5. Active cloud workspace write-fenced / sealed / account sealed / read-only.
                shell
                    .cloud
                    .set_workspace_write_fenced(acct.clone(), "ws-active".into(), true);
                assert_parity(shell, "cloud active write-fenced");
                shell.sync_contributions_for_frame(cx);
                assert!(!editor_a.read(cx).has_host_action_handler());
                shell
                    .cloud
                    .set_workspace_write_fenced(acct.clone(), "ws-active".into(), false);

                shell
                    .cloud
                    .workspace_access
                    .insert((acct.clone(), "ws-active".into()), AccountAccess::Sealed);
                assert_parity(shell, "cloud active workspace sealed");
                shell
                    .cloud
                    .workspace_access
                    .remove(&(acct.clone(), "ws-active".into()));

                shell
                    .cloud
                    .access
                    .insert(acct.clone(), AccountAccess::Sealed);
                assert_parity(shell, "cloud account sealed");
                shell
                    .cloud
                    .access
                    .insert(acct.clone(), AccountAccess::Active);

                bind_cloud_for_test(shell, "https://cloud.example.com/", "user-1", "ws-ro", true);
                assert_parity(shell, "cloud catalog read_only");
                shell.sync_contributions_for_frame(cx);
                assert!(!editor_a.read(cx).has_host_action_handler());

                // Switch back to writable cloud workspace -> rebinds both editors.
                bind_cloud_for_test(
                    shell,
                    "https://other.example.com/",
                    "user-2",
                    "ws-rw",
                    false,
                );
                assert_parity(shell, "cloud writable account 2");
                shell.sync_contributions_for_frame(cx);
                assert!(editor_a.read(cx).has_host_action_handler());
                assert!(editor_b.read(cx).has_host_action_handler());

                // 6. Close pane B -> unbinds editor B while pane A stays bound.
                assert!(shell.state.split.close_pane(1));
                shell.sync_contributions_for_frame(cx);
                assert!(!editor_b.read(cx).has_host_action_handler());
                assert!(editor_b.read(cx).host_actions().format_toolbar.is_empty());
                assert!(editor_a.read(cx).has_host_action_handler());

                // 7. Navigate pane A off document to AllDocs -> unbinds editor A.
                let nav_scope = shell.state.current_scope();
                shell.state.split.panes[0].navigate(nav_scope, DesktopRoute::AllDocs, None);
                shell.sync_contributions_for_frame(cx);
                assert!(!editor_a.read(cx).has_host_action_handler());
                assert!(editor_a.read(cx).host_actions().format_toolbar.is_empty());
            })
            .expect("parity and unbind regression");
    });
}

#[test]
fn same_entity_mid_frame_mode_switch_rebinds_without_page_generation_bump() {
    let ui = Ui::new();
    let shows_calls = Rc::new(Cell::new(0usize));
    let shows_calls_cb = shows_calls.clone();

    ui.shell(|shell, _, cx| {
        let _rendering = shell.rendering_contributions();
        shell.configure_for_test(|slots| {
            let editors = slots.editors();
            let calls = shows_calls_cb.clone();
            slots.add_editor_action(EditorAction {
                action: sample_action("contrib.mode.edgeless"),
                format_toolbar: false,
                slash_menu: false,
                empty_paragraph: false,
                edgeless_selection: true,
                code_block_toolbar: false,
                image_block_toolbar: false,
                visible: Some(Rc::new(move |scope, cx| {
                    calls.set(calls.get() + 1);
                    editors
                        .for_doc(scope, cx)
                        .and_then(|handle| handle.selection_snapshot(cx).ok())
                        .is_some_and(|sel| sel.edgeless)
                })),
                run: Rc::new(|_, _| None),
            });
        });
        let pane_id = shell.state.split.panes[0].id;
        let doc_id = shell.state.split.panes[0]
            .active_route()
            .doc_id()
            .expect("doc_id")
            .to_owned();
        let editor = shell.editor_host.pane_entity(pane_id).expect("editor");
        let old_id = editor.entity_id();
        let old_gen = editor.read(cx).page_generation();

        // Shell pane already targets Edgeless while PlaygroundView is still in Page mode.
        shell.state.split.panes[0].set_mode(DocViewMode::Edgeless);
        shows_calls.set(0);
        shell.sync_contributions(cx);
        assert_eq!(shows_calls.get(), 1);
        assert!(!editor.read(cx).has_host_action_handler());
        assert!(editor.read(cx).host_actions().edgeless_selection.is_empty());

        // Mid-frame: `ensure_pane_editor` switches the SAME entity to Edgeless without bumping
        // `page_generation`.
        let mounted = shell
            .editor_host
            .ensure_pane_editor(
                pane_id,
                &doc_id,
                DocViewMode::Edgeless,
                shell.state.theme,
                false,
                0.0,
                0.0,
                640.0,
                720.0,
                &mut shell.state.store,
                cx,
            )
            .expect("edgeless editor");
        assert_eq!(mounted.entity_id(), old_id);
        assert_eq!(mounted.read(cx).page_generation(), old_gen);

        // Same frame: `connect_editor_actions` must detect actual `view.mode()` change and bind.
        shows_calls.set(0);
        shell.connect_editor_actions(pane_id, cx);
        assert_eq!(
            shows_calls.get(),
            1,
            "mid-frame Page -> Edgeless switch must re-evaluate shows()"
        );
        assert!(mounted.read(cx).has_host_action_handler());
        assert_eq!(mounted.read(cx).host_actions().edgeless_selection.len(), 1);
    });
}

#[test]
fn same_entity_mid_frame_unlock_rebinds_without_page_generation_bump() {
    let ui = Ui::new();
    let shows_calls = Rc::new(Cell::new(0usize));
    let shows_calls_cb = shows_calls.clone();

    ui.shell(|shell, _, cx| {
        let _rendering = shell.rendering_contributions();
        shell.configure_for_test(|slots| {
            let editors = slots.editors();
            let calls = shows_calls_cb.clone();
            slots.add_editor_action(EditorAction {
                action: sample_action("contrib.unlock.editable"),
                format_toolbar: true,
                slash_menu: false,
                empty_paragraph: false,
                edgeless_selection: false,
                code_block_toolbar: false,
                image_block_toolbar: false,
                visible: Some(Rc::new(move |scope, cx| {
                    calls.set(calls.get() + 1);
                    editors
                        .for_doc(scope, cx)
                        .and_then(|handle| handle.selection_snapshot(cx).ok())
                        .is_some_and(|sel| !sel.readonly)
                })),
                run: Rc::new(|_, _| None),
            });
        });
        let pane_id = shell.state.split.panes[0].id;
        let doc_id = shell.state.split.panes[0]
            .active_route()
            .doc_id()
            .expect("doc_id")
            .to_owned();
        let editor = shell.editor_host.pane_entity(pane_id).expect("editor");
        let old_id = editor.entity_id();
        let old_gen = editor.read(cx).page_generation();

        // Simulate shell unlocked (`is_pane_readonly_fast == false`) while PlaygroundView is still
        // read-only from the previous locked frame.
        editor.update(cx, |view, cx| view.set_page_readonly(true, cx));
        shows_calls.set(0);
        shell.sync_contributions(cx);
        assert_eq!(shows_calls.get(), 1);
        assert!(!editor.read(cx).has_host_action_handler());
        assert!(editor.read(cx).host_actions().format_toolbar.is_empty());

        // Mid-frame: `ensure_pane_editor` clears read-only on the SAME entity without bumping
        // `page_generation`.
        let mounted = shell
            .editor_host
            .ensure_pane_editor(
                pane_id,
                &doc_id,
                DocViewMode::Page,
                shell.state.theme,
                false,
                0.0,
                0.0,
                640.0,
                720.0,
                &mut shell.state.store,
                cx,
            )
            .expect("unlocked editor");
        assert_eq!(mounted.entity_id(), old_id);
        assert_eq!(mounted.read(cx).page_generation(), old_gen);
        assert!(!mounted.read(cx).page_readonly());

        // Same frame: `connect_editor_actions` must detect `page_readonly` change and bind.
        shows_calls.set(0);
        shell.connect_editor_actions(pane_id, cx);
        assert_eq!(
            shows_calls.get(),
            1,
            "mid-frame Locked -> Unlocked switch must re-evaluate shows()"
        );
        assert!(mounted.read(cx).has_host_action_handler());
        assert_eq!(mounted.read(cx).host_actions().format_toolbar.len(), 1);
    });
}

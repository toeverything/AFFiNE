#![cfg(not(target_family = "wasm"))]
//! Tests for contributed `Editor -> General` settings toggles, `SettingsScope::has_feature`,
//! nested settings confirmation, and post-commit contribution visibility invalidation.

mod invalidation_tests;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_client::{AccountAccess, DEFAULT_CLOUD_SERVER_ID, PlatformKind, ServerRegistry};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{AppContext as _, Context, IntoElement, Render, Styled, Window};
use ui_tokens::{ThemeMode, icons};

use super::{Page, tests::Session};
use crate::{
    CornerWidget, DesktopModal, DesktopRoute, DocInspectorTab, SettingsToggle,
    SettingsToggleConfirm, SidebarNavItem, SidebarTab, SidebarTabPlacement, ToggleState,
};

struct SampleView;

impl Render for SampleView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div().size_full()
    }
}

#[test]
fn editor_general_toggle_slot_is_empty_by_default_and_renders_registered_toggles_before_fonts() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    app.click(Page::Editor.id());
    app.shell(|shell, window, _| {
        assert!(!shell.server_features_used().get());
        let els = &window.frame_snapshot().elements;
        assert!(
            !els.keys().any(|key| key.starts_with("contrib.")),
            "empty registry must add no contributed elements"
        );
    });

    let show_second = Rc::new(Cell::new(false));
    let show_second_cb = show_second.clone();
    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            // Unprefixed ID is ignored.
            slots.add_editor_general_toggle(SettingsToggle {
                id: "unprefixed.toggle",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Ignored".into(),
                        description: "Ignored row".into(),
                        checked: false,
                        confirm: None,
                    })
                }),
                commit: Rc::new(|_, _| false),
            });
            // First registration replaced idempotently by second registration with the same ID.
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.first_toggle",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Stale label".into(),
                        description: "Stale description".into(),
                        checked: false,
                        confirm: None,
                    })
                }),
                commit: Rc::new(|_, _| false),
            });
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.first_toggle",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Smart formatting".into(),
                        description: "Apply automatic formatting rules".into(),
                        checked: true,
                        confirm: None,
                    })
                }),
                commit: Rc::new(|_, _| false),
            });
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.second_toggle",
                invalidates_tabs: &[],
                read: Rc::new(move |_, _, _| {
                    show_second_cb.get().then(|| ToggleState {
                        label: "Secondary option".into(),
                        description: "Visible when enabled".into(),
                        checked: false,
                        confirm: None,
                    })
                }),
                commit: Rc::new(|_, _| false),
            });
        });
        cx.notify();
    });
    app.run_until_parked();

    app.shell(|shell, window, _| {
        assert!(shell.server_features_used().get());
        assert_eq!(shell.contributions.editor_general_toggles.len(), 2);
        let els = &window.frame_snapshot().elements;
        assert!(!els.contains_key("unprefixed.toggle"));
        assert!(els.contains_key("contrib.first_toggle"));
        assert!(!els.contains_key("contrib.second_toggle"));
        let toggle_y = els["contrib.first_toggle"].bounds.y;
        let font_y = els["desktop.settings.font.sans"].bounds.y;
        assert!(
            toggle_y < font_y,
            "contributed toggle ({toggle_y}) must render before font row ({font_y})"
        );
    });

    show_second.set(true);
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();
    app.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        let first_y = els["contrib.first_toggle"].bounds.y;
        let second_y = els["contrib.second_toggle"].bounds.y;
        let font_y = els["desktop.settings.font.sans"].bounds.y;
        assert!(first_y < second_y && second_y < font_y);
    });
}

#[test]
fn settings_scope_has_feature_covers_signed_in_signed_out_unknown_and_multi_origin_isolation() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    let official_origin = CanonicalOrigin::parse("https://cloud.example.com").unwrap();
    let self_hosted_origin = CanonicalOrigin::parse("https://self.example.com").unwrap();
    let official_account = AccountScope {
        origin: official_origin.clone(),
        user_id: "lin".into(),
    };
    let self_hosted_account = AccountScope {
        origin: self_hosted_origin.clone(),
        user_id: "ada".into(),
    };

    let mut registry = ServerRegistry::new(PlatformKind::Desktop, official_origin.as_str());
    registry
        .add_self_hosted_server("self-1", self_hosted_origin.as_str(), None)
        .unwrap();

    // Case 1: signed out, servers known without config -> None.
    app.shell(|shell, _, _| {
        shell.cloud.active_scope = None;
        shell.cloud.servers = registry.list().to_vec();
        let scope = shell.settings_scope();
        assert_eq!(scope.account(), None);
        assert_eq!(scope.origin(), Some(&official_origin));
        assert_eq!(scope.has_feature("Sync"), None);
    });

    // Populate distinct features per origin.
    registry
        .update_server_config(
            DEFAULT_CLOUD_SERVER_ID,
            serde_json::json!({ "features": ["Sync", "Search"] }),
        )
        .unwrap();
    registry
        .update_server_config("self-1", serde_json::json!({ "features": ["Audit"] }))
        .unwrap();

    let cases: [(
        &str,
        Option<&AccountScope>,
        AccountAccess,
        &str,
        Option<bool>,
    ); 7] = [
        (
            "signed out known present",
            None,
            AccountAccess::SignedOut,
            "Sync",
            Some(true),
        ),
        (
            "signed out known absent",
            None,
            AccountAccess::SignedOut,
            "Audit",
            Some(false),
        ),
        (
            "signed in official present",
            Some(&official_account),
            AccountAccess::Active,
            "Search",
            Some(true),
        ),
        (
            "signed in official isolated from self-hosted",
            Some(&official_account),
            AccountAccess::Active,
            "Audit",
            Some(false),
        ),
        (
            "signed in self-hosted present",
            Some(&self_hosted_account),
            AccountAccess::Active,
            "Audit",
            Some(true),
        ),
        (
            "signed in self-hosted isolated from official",
            Some(&self_hosted_account),
            AccountAccess::Active,
            "Sync",
            Some(false),
        ),
        (
            "sealed account falls back to default server",
            Some(&self_hosted_account),
            AccountAccess::Sealed,
            "Sync",
            Some(true),
        ),
    ];

    for (label, account, access, feature, expected) in cases {
        app.shell(|shell, _, _| {
            shell.cloud.servers = registry.list().to_vec();
            shell.cloud.active_scope = account.cloned();
            shell.cloud.access.clear();
            if let Some(acc) = account {
                shell.cloud.access.insert(acc.clone(), access);
            }
            let scope = shell.settings_scope();
            assert_eq!(scope.has_feature(feature), expected, "{label}");
        });
    }

    // No known servers -> None.
    app.shell(|shell, _, _| {
        shell.cloud.active_scope = None;
        shell.cloud.servers.clear();
        let scope = shell.settings_scope();
        assert_eq!(scope.origin(), None);
        assert_eq!(scope.has_feature("Sync"), None);
    });
}

#[test]
fn direct_toggle_commit_closes_settings_on_true_and_keeps_open_on_false() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    let checked = Rc::new(Cell::new(false));
    let commits = Rc::new(RefCell::new(Vec::<bool>::new()));
    let should_close = Rc::new(Cell::new(false));

    let checked_read = checked.clone();
    let checked_commit = checked.clone();
    let commits_cb = commits.clone();
    let close_cb = should_close.clone();

    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.direct_toggle",
                invalidates_tabs: &[],
                read: Rc::new(move |_, _, _| {
                    Some(ToggleState {
                        label: "Direct toggle".into(),
                        description: "Commits immediately".into(),
                        checked: checked_read.get(),
                        confirm: None,
                    })
                }),
                commit: Rc::new(move |next, _| {
                    commits_cb.borrow_mut().push(next);
                    checked_commit.set(next);
                    close_cb.get()
                }),
            });
        });
        cx.notify();
    });
    app.click(Page::Editor.id());

    // First click: commit returns false -> Settings stays open.
    app.click("contrib.direct_toggle");
    assert_eq!(*commits.borrow(), vec![true]);
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
    });

    // Second click: commit returns true -> Settings closes.
    should_close.set(true);
    app.click("contrib.direct_toggle");
    assert_eq!(*commits.borrow(), vec![true, false]);
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, None);
    });
}

#[test]
fn confirmed_toggle_traps_focus_restores_on_cancel_rejects_drift_and_commits_on_confirm() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    let visible = Rc::new(Cell::new(true));
    let checked = Rc::new(Cell::new(true));
    let commits = Rc::new(RefCell::new(Vec::<bool>::new()));

    let vis_read = visible.clone();
    let chk_read = checked.clone();
    let chk_commit = checked.clone();
    let commits_cb = commits.clone();

    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.confirmed_toggle",
                invalidates_tabs: &[],
                read: Rc::new(move |_, _, _| {
                    vis_read.get().then(|| ToggleState {
                        label: "Protected feature".into(),
                        description: "Requires confirmation".into(),
                        checked: chk_read.get(),
                        confirm: Some(SettingsToggleConfirm {
                            title: "Turn off feature?".into(),
                            body: "Disabling removes related panels.".into(),
                            confirm_label: "Turn off".into(),
                            destructive: true,
                        }),
                    })
                }),
                commit: Rc::new(move |next, _| {
                    commits_cb.borrow_mut().push(next);
                    chk_commit.set(next);
                    true
                }),
            });
        });
        cx.notify();
    });
    app.click(Page::Editor.id());

    // Click toggle -> opens nested confirm modal, does not commit yet.
    app.click("contrib.confirmed_toggle");
    assert!(commits.borrow().is_empty());
    assert!(app.shows("desktop.settings.editor.toggle_confirm"));
    app.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        assert!(els["desktop.settings.editor.toggle_confirm.confirm"].focused);
    });

    // Tab / Shift+Tab trap focus inside the nested confirmation dialog.
    assert!(app.press_key("tab"));
    app.shell(|_, window, _| {
        assert!(
            window.frame_snapshot().elements["desktop.settings.editor.toggle_confirm.close"]
                .focused
        );
    });
    assert!(app.press_key("tab"));
    app.shell(|_, window, _| {
        assert!(
            window.frame_snapshot().elements["desktop.settings.editor.toggle_confirm.cancel"]
                .focused
        );
    });
    assert!(app.press_key("shift-tab"));
    app.shell(|_, window, _| {
        assert!(
            window.frame_snapshot().elements["desktop.settings.editor.toggle_confirm.close"]
                .focused
        );
    });

    // Escape closes only the nested confirm and restores focus to the toggle switch.
    assert!(app.press_key("escape"));
    assert!(!app.shows("desktop.settings.editor.toggle_confirm"));
    app.shell(|shell, window, _| {
        assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
        assert!(window.frame_snapshot().elements["contrib.confirmed_toggle"].focused);
    });

    // Drift checks: scope change, visibility flip, and old checked value change all reject commit.
    for drift in ["checked", "visibility", "scope"] {
        visible.set(true);
        checked.set(true);
        app.shell(|_, _, cx| cx.notify());
        app.run_until_parked();
        app.click("contrib.confirmed_toggle");
        assert!(
            app.shows("desktop.settings.editor.toggle_confirm"),
            "{drift}"
        );
        match drift {
            "checked" => checked.set(false),
            "visibility" => visible.set(false),
            "scope" => {
                app.shell(|shell, _, cx| {
                    let origin = CanonicalOrigin::parse("https://other.example.com").unwrap();
                    let acc = AccountScope {
                        origin,
                        user_id: "bob".into(),
                    };
                    shell
                        .cloud
                        .access
                        .insert(acc.clone(), AccountAccess::Active);
                    shell.cloud.active_scope = Some(acc);
                    cx.notify();
                });
            }
            _ => unreachable!(),
        }
        app.click("desktop.settings.editor.toggle_confirm.confirm");
        assert!(
            commits.borrow().is_empty(),
            "drift case {drift} must not invoke commit"
        );
        assert!(
            !app.shows("desktop.settings.editor.toggle_confirm"),
            "{drift}"
        );
        app.shell(|shell, _, _| {
            assert_eq!(shell.state.modal, Some(DesktopModal::Settings), "{drift}");
        });
    }

    // Restore clean state and confirm -> commits and closes Settings.
    visible.set(true);
    checked.set(true);
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();
    app.click("contrib.confirmed_toggle");
    assert!(app.shows("desktop.settings.editor.toggle_confirm"));
    app.click("desktop.settings.editor.toggle_confirm.confirm");
    assert_eq!(*commits.borrow(), vec![false]);
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, None);
    });
}

#[test]
fn confirmed_toggle_handles_async_server_features_and_external_settings_close() {
    let origin = CanonicalOrigin::parse("https://cloud.example.com").unwrap();
    // Table-driven async server_features arrival while confirm is open:
    // (arriving features, expected commit called, expected modal closed).
    let cases: [(&str, &[&str], bool); 2] = [
        ("features arrive allowing toggle", &["Sync"], true),
        ("features arrive disabling toggle", &[], false),
    ];
    for (label, features, should_commit) in cases {
        let app = Session::new(1280, 800, ThemeMode::Light);
        let commits = Rc::new(RefCell::new(Vec::<bool>::new()));
        let commits_cb = commits.clone();
        let mut registry = ServerRegistry::new(PlatformKind::Desktop, origin.as_str());
        app.shell(|shell, _, cx| {
            shell.cloud.servers = registry.list().to_vec();
            shell.configure_for_test(|slots| {
                slots.add_editor_general_toggle(SettingsToggle {
                    id: "contrib.async_feat_toggle",
                    invalidates_tabs: &[],
                    read: Rc::new(|scope, _, _| {
                        if scope.has_feature("Sync") == Some(false) {
                            return None;
                        }
                        Some(ToggleState {
                            label: "Synced feature".into(),
                            description: "Allowed unless server disables Sync".into(),
                            checked: true,
                            confirm: Some(SettingsToggleConfirm {
                                title: "Disable Synced feature?".into(),
                                body: "Confirm change.".into(),
                                confirm_label: "Disable".into(),
                                destructive: false,
                            }),
                        })
                    }),
                    commit: Rc::new(move |next, _| {
                        commits_cb.borrow_mut().push(next);
                        true
                    }),
                });
            });
            cx.notify();
        });
        app.click(Page::Editor.id());
        app.click("contrib.async_feat_toggle");
        assert!(
            app.shows("desktop.settings.editor.toggle_confirm"),
            "{label}"
        );

        // Server features arrive asynchronously while the confirmation modal is open.
        registry
            .update_server_config(
                DEFAULT_CLOUD_SERVER_ID,
                serde_json::json!({ "features": features }),
            )
            .unwrap();
        app.shell(|shell, _, cx| {
            shell.cloud.servers = registry.list().to_vec();
            cx.notify();
        });
        app.run_until_parked();
        app.click("desktop.settings.editor.toggle_confirm.confirm");

        if should_commit {
            assert_eq!(*commits.borrow(), vec![false], "{label}");
            app.shell(|shell, _, _| assert_eq!(shell.state.modal, None, "{label}"));
        } else {
            assert!(commits.borrow().is_empty(), "{label}");
            assert!(
                !app.shows("desktop.settings.editor.toggle_confirm"),
                "{label}"
            );
            app.shell(|shell, _, _| {
                assert_eq!(shell.state.modal, Some(DesktopModal::Settings), "{label}");
            });
        }
    }

    // External close_modal + reopen Settings must never resurrect a stale nested confirm.
    let app = Session::new(1280, 800, ThemeMode::Light);
    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.reopen_guard",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Guarded".into(),
                        description: "Must not resurrect across reopen".into(),
                        checked: true,
                        confirm: Some(SettingsToggleConfirm {
                            title: "Confirm?".into(),
                            body: "Body".into(),
                            confirm_label: "Confirm".into(),
                            destructive: true,
                        }),
                    })
                }),
                commit: Rc::new(|_, _| true),
            });
        });
        cx.notify();
    });
    app.click(Page::Editor.id());
    app.click("contrib.reopen_guard");
    assert!(app.shows("desktop.settings.editor.toggle_confirm"));

    app.shell(|shell, _, cx| {
        shell.state.close_modal();
        cx.notify();
    });
    app.run_until_parked();
    app.shell(|shell, window, cx| {
        shell.open_settings(window, cx);
    });
    app.run_until_parked();
    app.click(Page::Editor.id());
    assert!(
        !app.shows("desktop.settings.editor.toggle_confirm"),
        "stale nested confirm must not resurrect after external close and reopen"
    );
}

#[test]
fn toggle_commit_evicts_hidden_contribution_views_exits_stale_routes_and_rebuilds_when_restored() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    let enabled = Rc::new(Cell::new(true));
    let tab_builds = Rc::new(Cell::new(0usize));
    let nav_builds = Rc::new(Cell::new(0usize));
    let corner_builds = Rc::new(Cell::new(0usize));

    let doc_id = app.shell(|shell, _, cx| {
        let doc_id = shell
            .state
            .store
            .docs
            .values()
            .find(|d| !d.meta.trashed)
            .map(|d| d.meta.id.clone())
            .unwrap();
        let (en_tab, en_nav, en_corner, en_read, en_commit) = (
            enabled.clone(),
            enabled.clone(),
            enabled.clone(),
            enabled.clone(),
            enabled.clone(),
        );
        let (tb, nb, cb) = (
            tab_builds.clone(),
            nav_builds.clone(),
            corner_builds.clone(),
        );
        shell.configure_for_test(|slots| {
            slots.add_sidebar_tab(SidebarTab {
                id: "contrib.opt_tab",
                label: "Opt Tab",
                label_in: None,
                icon: icons::INFORMATION,
                placement: SidebarTabPlacement::AfterBuiltIn,
                visible: Some(Rc::new(move |_, _| en_tab.get())),
                build: Rc::new(move |_, cx| {
                    tb.set(tb.get() + 1);
                    cx.new(|_| SampleView).into()
                }),
            });
            slots.add_sidebar_nav_item(SidebarNavItem {
                id: "contrib.opt_nav",
                label: "Opt Nav",
                label_in: None,
                icon: icons::INFORMATION,
                visible: Some(Rc::new(move |_, _| en_nav.get())),
                build: Rc::new(move |_, cx| {
                    nb.set(nb.get() + 1);
                    cx.new(|_| SampleView).into()
                }),
            });
            slots.add_corner_widget(CornerWidget {
                id: "contrib.opt_corner",
                visible: Some(Rc::new(move |_, _| en_corner.get())),
                build: Rc::new(move |_, cx| {
                    cb.set(cb.get() + 1);
                    cx.new(|_| SampleView).into()
                }),
            });
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.master_toggle",
                invalidates_tabs: &["contrib.opt_tab"],
                read: Rc::new(move |_, _, _| {
                    Some(ToggleState {
                        label: "Master feature".into(),
                        description: "Controls contributed surfaces".into(),
                        checked: en_read.get(),
                        confirm: None,
                    })
                }),
                commit: Rc::new(move |next, _| {
                    en_commit.set(next);
                    true
                }),
            });
        });

        // Close settings briefly to mount tab, nav, and corner widget views into caches.
        shell.state.close_modal();
        shell.state.open_doc_in_active_pane(&doc_id);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.opt_tab"));
        cx.notify();
        doc_id
    });
    app.run_until_parked();

    // Open contributed nav item in a split pane so both doc inspector + nav route + corner are live.
    app.shell(|shell, _, cx| {
        let scope = shell.state.current_scope();
        shell.state.split.open_in_split(
            scope,
            DesktopRoute::Contributed("contrib.opt_nav".into()),
            crate::DocViewMode::Page,
        );
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(tab_builds.get(), 1);
    assert_eq!(nav_builds.get(), 1);
    assert_eq!(corner_builds.get(), 1);

    // Open Settings -> Editor and turn off the master toggle.
    app.shell(|shell, window, cx| {
        shell.state.split.focus_pane(0);
        shell.open_settings(window, cx);
    });
    app.run_until_parked();
    app.click(Page::Editor.id());
    app.click("contrib.master_toggle");
    app.run_until_parked();

    // Settings closed, cached views evicted, stale nav route & inspector tab exited safely.
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, None);
        assert_eq!(shell.state.inspector_tab, Some(DocInspectorTab::Info));
        assert!(!shell.state.split.has_contributed_routes());
        assert_eq!(shell.contributions.cached_view_counts(), (0, 0, false));
    });

    // Re-enable via Settings -> Editor toggle and confirm all three surfaces cleanly rebuild.
    app.shell(|shell, window, cx| shell.open_settings(window, cx));
    app.run_until_parked();
    app.click(Page::Editor.id());
    app.click("contrib.master_toggle");
    app.run_until_parked();

    app.shell(|shell, _, cx| {
        shell.state.split.focus_pane(0);
        shell.state.open_doc_in_active_pane(&doc_id);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.opt_tab"));
        let scope = shell.state.current_scope();
        shell.state.split.open_in_split(
            scope,
            DesktopRoute::Contributed("contrib.opt_nav".into()),
            crate::DocViewMode::Page,
        );
        shell.state.split.focus_pane(0);
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(tab_builds.get(), 2);
    assert_eq!(nav_builds.get(), 2);
    assert_eq!(corner_builds.get(), 2);
}

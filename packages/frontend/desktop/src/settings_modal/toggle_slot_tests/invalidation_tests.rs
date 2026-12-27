//! Regression tests for live-pane visibility guards, collapsed split corner caching,
//! per-document tab cache isolation, and nested confirm registration/copy drift.

use ui::PlatformWindow as _;

use super::*;
#[test]
fn sidebar_tab_visible_guards_live_panes_on_first_frame_navigation_and_split() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    let (doc_a, doc_b) = app.shell(|shell, _, cx| {
        let mut docs = shell
            .state
            .store
            .docs
            .values()
            .filter(|d| !d.meta.trashed)
            .map(|d| d.meta.id.clone());
        let doc_a = docs.next().expect("first doc");
        let doc_b = docs.next().expect("second doc");
        shell.configure_for_test(|slots| {
            let editors = slots.editors();
            slots.add_sidebar_tab(SidebarTab {
                id: "contrib.live_guard_tab",
                label: "Live Guard",
                label_in: None,
                icon: icons::INFORMATION,
                placement: SidebarTabPlacement::AfterBuiltIn,
                visible: Some(Rc::new(move |scope, cx| {
                    assert!(
                        editors.for_doc(scope, cx).is_some(),
                        "tab.visible must only be called once scope is in live.panes"
                    );
                    true
                })),
                build: Rc::new(|_, cx| cx.new(|_| SampleView).into()),
            });
            slots.add_corner_widget(CornerWidget {
                id: "contrib.live_guard_corner",
                visible: Some(Rc::new(|_, _| true)),
                build: Rc::new(|_, cx| cx.new(|_| SampleView).into()),
            });
        });
        shell.state.close_modal();
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.live_guard_tab"));
        cx.notify();
        (doc_a, doc_b)
    });
    app.run_until_parked();

    // AllDocs -> Doc A first frame must not panic or evict contributed inspector tab.
    app.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(&doc_a);
        cx.notify();
    });
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(
            shell.state.inspector_tab,
            Some(DocInspectorTab::Contributed("contrib.live_guard_tab"))
        );
    });

    // Opening Doc B in a new split pane on first frame must also not panic or evict tab.
    app.shell(|shell, _, cx| {
        let scope = shell.state.current_scope();
        shell.state.split.open_in_split(
            scope,
            DesktopRoute::Doc(doc_b.clone()),
            crate::DocViewMode::Page,
        );
        cx.notify();
    });
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(
            shell.state.inspector_tab,
            Some(DocInspectorTab::Contributed("contrib.live_guard_tab"))
        );
    });
}

#[test]
fn collapsed_split_corner_widget_does_not_rebuild_per_frame_and_evicts_when_expanded() {
    let mut app = Session::new(560, 800, ThemeMode::Light);
    let corner_builds = Rc::new(Cell::new(0usize));
    let cb = corner_builds.clone();
    app.shell(|shell, _, cx| {
        let doc_id = shell
            .state
            .store
            .docs
            .values()
            .find(|d| !d.meta.trashed)
            .map(|d| d.meta.id.clone())
            .unwrap();
        shell.configure_for_test(|slots| {
            slots.add_sidebar_nav_item(SidebarNavItem {
                id: "contrib.full_nav",
                label: "Full Nav",
                label_in: None,
                icon: icons::INFORMATION,
                visible: None,
                build: Rc::new(|_, cx| cx.new(|_| SampleView).into()),
            });
            slots.add_corner_widget(CornerWidget {
                id: "contrib.split_corner",
                visible: Some(Rc::new(|state, _| {
                    state.trailing_nav_item != Some("contrib.full_nav")
                })),
                build: Rc::new(move |_, cx| {
                    cb.set(cb.get() + 1);
                    cx.new(|_| SampleView).into()
                }),
            });
        });
        shell.state.close_modal();
        shell.state.open_doc_in_active_pane(&doc_id);
        let scope = shell.state.current_scope();
        shell.state.split.open_in_split(
            scope,
            DesktopRoute::Contributed("contrib.full_nav".into()),
            crate::DocViewMode::Page,
        );
        shell.state.split.focus_pane(0);
        cx.notify();
    });

    // At < 640px collapsed width, only pane 0 (Doc) is visible, so corner stays cached across frames.
    for _ in 0..4 {
        app.shell(|_, _, cx| cx.notify());
        app.run_until_parked();
    }
    assert_eq!(
        corner_builds.get(),
        1,
        "collapsed split must not destroy and rebuild corner_widget each frame"
    );
    app.shell(|shell, _, _| {
        assert!(shell.contributions.cached_view_counts().2);
    });

    // Expanding to >= 640px exposes trailing pane 1 (contrib.full_nav) -> corner hides & evicts.
    app.window.resize(ui::size(ui::px(1280.0), ui::px(800.0)));
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();
    assert_eq!(corner_builds.get(), 1);
    app.shell(|shell, _, _| {
        assert!(
            !shell.contributions.cached_view_counts().2,
            "expanded split showing trailing contrib.full_nav must evict corner_widget cache"
        );
    });
}

#[test]
fn tab_cache_avoids_cross_doc_borrowing_and_invalidates_tabs_on_both_commit_outcomes() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    let doc_a_visible = Rc::new(Cell::new(true));
    let doc_b_visible = Rc::new(Cell::new(false));
    let tab_a_builds = Rc::new(Cell::new(0usize));
    let tab_other_builds = Rc::new(Cell::new(0usize));

    let (doc_a, doc_b) = app.shell(|shell, _, cx| {
        let mut docs = shell
            .state
            .store
            .docs
            .values()
            .filter(|d| !d.meta.trashed)
            .map(|d| d.meta.id.clone());
        let doc_a = docs.next().expect("doc A");
        let doc_b = docs.next().expect("doc B");
        let (da_id, db_id) = (doc_a.clone(), doc_b.clone());
        let (vis_a, vis_b) = (doc_a_visible.clone(), doc_b_visible.clone());
        let (tb_a, tb_other) = (tab_a_builds.clone(), tab_other_builds.clone());
        let vis_a_toggle = doc_a_visible.clone();

        shell.configure_for_test(|slots| {
            slots.add_sidebar_tab(SidebarTab {
                id: "contrib.tab_a",
                label: "Tab A",
                label_in: None,
                icon: icons::INFORMATION,
                placement: SidebarTabPlacement::AfterBuiltIn,
                visible: Some(Rc::new(move |scope, _| {
                    if scope.doc_id == da_id {
                        vis_a.get()
                    } else if scope.doc_id == db_id {
                        vis_b.get()
                    } else {
                        true
                    }
                })),
                build: Rc::new(move |_, cx| {
                    tb_a.set(tb_a.get() + 1);
                    cx.new(|_| SampleView).into()
                }),
            });
            slots.add_sidebar_tab(SidebarTab {
                id: "contrib.tab_other",
                label: "Tab Other",
                label_in: None,
                icon: icons::INFORMATION,
                placement: SidebarTabPlacement::AfterBuiltIn,
                visible: Some(Rc::new(|_, _| true)),
                build: Rc::new(move |_, cx| {
                    tb_other.set(tb_other.get() + 1);
                    cx.new(|_| SampleView).into()
                }),
            });
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.unrelated_toggle",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Unrelated".into(),
                        description: "Does not invalidate any tab".into(),
                        checked: false,
                        confirm: None,
                    })
                }),
                commit: Rc::new(|_, _| false),
            });
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.targeted_toggle",
                invalidates_tabs: &["contrib.tab_a"],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Targeted".into(),
                        description: "Invalidates tab_a even when staying open".into(),
                        checked: true,
                        confirm: None,
                    })
                }),
                commit: Rc::new(move |next, _| {
                    vis_a_toggle.set(next);
                    false
                }),
            });
        });

        shell.state.close_modal();
        shell.state.open_doc_in_active_pane(&doc_a);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.tab_a"));
        cx.notify();
        (doc_a, doc_b)
    });
    app.run_until_parked();
    assert_eq!(tab_a_builds.get(), 1);

    // (a) A visible, B invisible -> visit B -> return to A must reuse A's cached view!
    app.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(&doc_b);
        cx.notify();
    });
    app.run_until_parked();
    app.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(&doc_a);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.tab_a"));
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(
        tab_a_builds.get(),
        1,
        "visiting Doc B where tab is hidden must not evict Doc A's cached view"
    );

    // Also cache contrib.tab_other on Doc A, then test A invisible / B visible -> revisit A evicts A.
    app.shell(|shell, _, cx| {
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.tab_other"));
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(tab_other_builds.get(), 1);

    doc_a_visible.set(false);
    doc_b_visible.set(true);
    app.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(&doc_b);
        cx.notify();
    });
    app.run_until_parked();
    app.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(&doc_a);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.tab_a"));
        cx.notify();
    });
    app.run_until_parked();
    // Re-enabling A must rebuild because visiting A while invisible evicted its stale cache.
    doc_a_visible.set(true);
    app.shell(|shell, _, cx| {
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.tab_a"));
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(tab_a_builds.get(), 2);

    // (b) Navigate to AllDocs and commit unrelated toggle (invalidates_tabs: &[]) -> caches stay!
    app.shell(|shell, window, cx| {
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        shell.open_settings(window, cx);
    });
    app.run_until_parked();
    let cached_before = app.shell(|shell, _, _| shell.contributions.cached_view_counts().0);
    assert_eq!(cached_before, 3);
    app.click(Page::Editor.id());
    app.click("contrib.unrelated_toggle");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
        assert_eq!(
            shell.contributions.cached_view_counts().0,
            cached_before,
            "unrelated toggle must leave all unmounted tab caches intact"
        );
    });

    // (c) Commit targeted toggle (invalidates_tabs: &["contrib.tab_a"], returns false) ->
    // only contrib.tab_a is evicted while contrib.tab_other remains cached!
    app.click("contrib.targeted_toggle");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
        assert_eq!(
            shell.contributions.cached_view_counts().0,
            cached_before - 1,
            "targeted toggle must evict only invalidates_tabs even when commit returns false"
        );
    });

    // Re-enable and return to Doc A: tab_a rebuilds (3), tab_other reuses its cached view.
    let tab_other_builds_before = tab_other_builds.get();
    doc_a_visible.set(true);
    app.shell(|shell, window, cx| {
        shell.dismiss_modal(window, cx);
        shell.state.open_doc_in_active_pane(&doc_a);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.tab_a"));
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(tab_a_builds.get(), 3);
    app.shell(|shell, _, cx| {
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.tab_other"));
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(tab_other_builds.get(), tab_other_builds_before);
}

#[test]
fn confirmed_toggle_rejects_replacement_reg_gen_and_confirm_copy_drift() {
    // (a) Same-ID replacement while confirm is open must reject old confirm and never call B.commit.
    let app = Session::new(1280, 800, ThemeMode::Light);
    let b_commits = Rc::new(Cell::new(0usize));
    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.replaceable",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Toggle A".into(),
                        description: "Original".into(),
                        checked: true,
                        confirm: Some(SettingsToggleConfirm {
                            title: "Turn off A?".into(),
                            body: "Safe action".into(),
                            confirm_label: "Confirm".into(),
                            destructive: false,
                        }),
                    })
                }),
                commit: Rc::new(|_, _| true),
            });
        });
        cx.notify();
    });
    app.click(Page::Editor.id());
    app.click("contrib.replaceable");
    assert!(app.shows("desktop.settings.editor.toggle_confirm"));

    let b_commits_cb = b_commits.clone();
    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.replaceable",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Toggle B".into(),
                        description: "Replaced".into(),
                        checked: true,
                        confirm: Some(SettingsToggleConfirm {
                            title: "Delete B?".into(),
                            body: "Destructive replacement".into(),
                            confirm_label: "Delete".into(),
                            destructive: true,
                        }),
                    })
                }),
                commit: Rc::new(move |_, _| {
                    b_commits_cb.set(b_commits_cb.get() + 1);
                    true
                }),
            });
        });
        cx.notify();
    });
    app.run_until_parked();
    app.click("desktop.settings.editor.toggle_confirm.confirm");
    assert_eq!(
        b_commits.get(),
        0,
        "confirming a dialog opened before same-ID replacement must never call B.commit"
    );
    assert!(!app.shows("desktop.settings.editor.toggle_confirm"));

    // (b) Confirm copy / destructive drift on the same registration must also reject commit.
    let app = Session::new(1280, 800, ThemeMode::Light);
    let destructive = Rc::new(Cell::new(false));
    let commits = Rc::new(Cell::new(0usize));
    let d_read = destructive.clone();
    let c_cb = commits.clone();
    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.copy_drift",
                invalidates_tabs: &[],
                read: Rc::new(move |_, _, _| {
                    let is_destructive = d_read.get();
                    Some(ToggleState {
                        label: "Copy drift".into(),
                        description: "Tests confirm copy equality".into(),
                        checked: true,
                        confirm: Some(SettingsToggleConfirm {
                            title: if is_destructive {
                                "Destructive confirm?".into()
                            } else {
                                "Safe confirm?".into()
                            },
                            body: "Details".into(),
                            confirm_label: "Confirm".into(),
                            destructive: is_destructive,
                        }),
                    })
                }),
                commit: Rc::new(move |_, _| {
                    c_cb.set(c_cb.get() + 1);
                    true
                }),
            });
        });
        cx.notify();
    });
    app.click(Page::Editor.id());
    app.click("contrib.copy_drift");
    assert!(app.shows("desktop.settings.editor.toggle_confirm"));

    destructive.set(true);
    app.click("desktop.settings.editor.toggle_confirm.confirm");
    assert_eq!(
        commits.get(),
        0,
        "confirm copy or destructive drift must reject commit"
    );
    assert!(!app.shows("desktop.settings.editor.toggle_confirm"));
}

#[test]
fn toggle_commit_with_mounted_editor_reading_sidebar_tab_does_not_reenter_shell_read() {
    let app = Session::new(1280, 800, ThemeMode::Light);
    let doc_id = app.shell(|shell, _, cx| {
        let doc_id = shell
            .state
            .store
            .docs
            .values()
            .find(|d| !d.meta.trashed)
            .map(|d| d.meta.id.clone())
            .expect("active doc");
        shell.configure_for_test(|slots| {
            let editors = slots.editors();
            slots.add_sidebar_tab(SidebarTab {
                id: "contrib.editor_reading_tab",
                label: "Editor Reading",
                label_in: None,
                icon: icons::INFORMATION,
                placement: SidebarTabPlacement::AfterBuiltIn,
                visible: Some(Rc::new(move |scope, cx| {
                    assert!(
                        editors.for_doc(scope, cx).is_some(),
                        "editors.for_doc must succeed during post-commit sync without re-entering shell.read"
                    );
                    true
                })),
                build: Rc::new(|_, cx| cx.new(|_| SampleView).into()),
            });
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.stay_open_toggle",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Stay open".into(),
                        description: "Returns false on commit".into(),
                        checked: false,
                        confirm: None,
                    })
                }),
                commit: Rc::new(|_, _| false),
            });
            slots.add_editor_general_toggle(SettingsToggle {
                id: "contrib.close_settings_toggle",
                invalidates_tabs: &[],
                read: Rc::new(|_, _, _| {
                    Some(ToggleState {
                        label: "Close settings".into(),
                        description: "Returns true on commit".into(),
                        checked: false,
                        confirm: None,
                    })
                }),
                commit: Rc::new(|_, _| true),
            });
        });
        shell.state.close_modal();
        shell.state.open_doc_in_active_pane(&doc_id);
        shell.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.editor_reading_tab"));
        cx.notify();
        doc_id
    });
    app.run_until_parked();

    // Open Settings -> Editor while doc is mounted and commit both false and true toggles.
    app.shell(|shell, window, cx| shell.open_settings(window, cx));
    app.run_until_parked();
    app.click(Page::Editor.id());
    app.click("contrib.stay_open_toggle");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
        assert_eq!(
            shell.state.inspector_tab,
            Some(DocInspectorTab::Contributed("contrib.editor_reading_tab"))
        );
    });

    app.click("contrib.close_settings_toggle");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, None);
        assert_eq!(
            shell.state.split.active().active_route().doc_id(),
            Some(doc_id.as_str())
        );
        assert_eq!(
            shell.state.inspector_tab,
            Some(DocInspectorTab::Contributed("contrib.editor_reading_tab"))
        );
    });
}

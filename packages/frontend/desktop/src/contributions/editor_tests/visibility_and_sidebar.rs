use super::*;

#[test]
fn editor_action_visibility_filters_surfaces_between_local_and_cloud_workspaces() {
    use std::sync::{Arc, Mutex};

    use affine_client::{AccountAccess, HostKind, WorkspaceSession, remote::RemoteWorkspace};
    use affine_store::CanonicalOrigin;

    use crate::cloud::*;
    use crate::doc_store::*;

    let ui = Ui::new();
    let started_surfaces: Rc<RefCell<Vec<HostActionSurface>>> = Rc::default();
    let started_cb = started_surfaces.clone();
    ui.shell(|shell, _, _| {
        let mut slots = WindowContributions { shell };
        slots.add_editor_action(EditorAction {
            action: HostAction {
                id: ACTION,
                label: "Note",
                description: "Write a note about the page.",
                group: "Notes",
                icon: icons::INFORMATION.name,
                keywords: &["note"],
                ..HostAction::default()
            },
            format_toolbar: true,
            slash_menu: true,
            empty_paragraph: true,
            edgeless_selection: false,
            code_block_toolbar: false,
            image_block_toolbar: false,
            visible: Some(Rc::new(|scope, _| scope.account.is_some())),
            run: Rc::new(move |event, cx| {
                started_cb.borrow_mut().push(event.surface);
                Some(
                    cx.new(|cx| ActionPanel {
                        focus: cx.focus_handle(),
                        swallow: false,
                    })
                    .into(),
                )
            }),
        });
    });
    ui.frame();

    // Local workspace (`account.is_none()`): `Space` types a space, and toolbar/Slash hide it.
    ui.add_paragraph("e-local");
    ui.select("e-local", 0, 0);
    ui.key("space");
    assert_eq!(ui.text("e-local"), " ");
    assert!(started_surfaces.borrow().is_empty());
    assert!(!ui.panel_shown());

    ui.select("p-1", 0, 4);
    assert!(!ui.has(&format!("overlay.format_toolbar.{ACTION}")));

    ui.add_paragraph("e-local-slash");
    ui.select("e-local-slash", 0, 0);
    ui.view(|view, window, cx| view.replace_text_in_range(None, "/", window, cx));
    assert!(!ui.has(&format!("overlay.slash_menu.item.{ACTION}")));
    ui.key("escape");

    // Switch to cloud workspace (`account.is_some()`): all three surfaces appear immediately.
    let account = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "user-vis".into(),
    };
    ui.shell(|s, _, cx| {
        s.state.store.workspaces[s.state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        let ws_id = s.state.store.active_workspace().id.clone();
        let session = Arc::new(Mutex::new(
            WorkspaceSession::new(&ws_id, "user-vis", 1, HostKind::Native, "", "", 1_000).unwrap(),
        ));
        s.cloud
            .access
            .insert(account.clone(), AccountAccess::Active);
        s.cloud.accounts.insert(
            account.clone(),
            DesktopCloudAccount {
                profile: None,
                workspaces: vec![RemoteWorkspace {
                    id: "remote-vis".into(),
                    name: "R".into(),
                    read_only: false,
                }],
            },
        );
        s.cloud.session_epochs.insert(account.clone(), 1);
        s.cloud.binding = Some(CloudBinding {
            scope: account.clone(),
            remote_id: "remote-vis".into(),
            shell_id: ws_id,
            session,
            editor_updates: PendingUpdates::default(),
            doc_id: None,
            collaborators: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_root_revision: None,
            #[cfg(target_arch = "wasm32")]
            web_doc_revisions: Default::default(),
        });
        cx.notify();
    });
    ui.frame();

    ui.add_paragraph("e-cloud");
    ui.select("e-cloud", 0, 0);
    ui.key("space");
    assert_eq!(ui.text("e-cloud"), "");
    assert_eq!(
        started_surfaces.borrow().as_slice(),
        &[HostActionSurface::EmptyParagraph]
    );
    assert!(ui.panel_shown());
    ui.key("escape");
    assert!(!ui.panel_shown());

    ui.select("p-1", 0, 4);
    assert!(ui.has(&format!("overlay.format_toolbar.{ACTION}")));

    ui.select("e-cloud", 0, 0);
    ui.view(|view, window, cx| view.replace_text_in_range(None, "/", window, cx));
    assert!(ui.has(&format!("overlay.slash_menu.item.{ACTION}")));
    ui.key("escape");

    // Switching back to local workspace clears the action again.
    ui.shell(|s, _, cx| {
        s.state.store.workspaces[s.state.store.active_workspace_idx].kind = WorkspaceKind::Local;
        s.cloud.binding = None;
        cx.notify();
    });
    ui.frame();

    ui.add_paragraph("e-local-again");
    ui.select("e-local-again", 0, 0);
    ui.key("space");
    assert_eq!(ui.text("e-local-again"), " ");
    assert!(!ui.panel_shown());
}

#[test]
fn panel_handle_open_sidebar_tab_expands_and_switches_right_sidebar() {
    const PROBE_TAB: &str = "contrib.probe";
    let ui = Ui::new();
    let captured_panel: Rc<RefCell<Option<PanelHandle>>> = Rc::default();
    let captured_cb = captured_panel.clone();
    ui.shell(|shell, _, _| {
        let mut slots = WindowContributions { shell };
        slots.add_sidebar_tab(SidebarTab {
            id: PROBE_TAB,
            label: "Probe",
            label_in: None,
            icon: icons::INFORMATION,
            placement: SidebarTabPlacement::AfterBuiltIn,
            visible: None,
            build: Rc::new(|_, cx| {
                cx.new(|cx| ActionPanel {
                    focus: cx.focus_handle(),
                    swallow: false,
                })
                .into()
            }),
        });
        slots.add_editor_action(EditorAction {
            action: HostAction {
                id: ACTION,
                label: "Note",
                description: "Write a note about the page.",
                group: "Notes",
                icon: icons::INFORMATION.name,
                keywords: &["note"],
                ..HostAction::default()
            },
            format_toolbar: false,
            slash_menu: false,
            empty_paragraph: true,
            edgeless_selection: false,
            code_block_toolbar: false,
            image_block_toolbar: false,
            visible: None,
            run: Rc::new(move |event, cx| {
                *captured_cb.borrow_mut() = Some(event.panel.clone());
                Some(
                    cx.new(|cx| ActionPanel {
                        focus: cx.focus_handle(),
                        swallow: false,
                    })
                    .into(),
                )
            }),
        });
    });
    ui.frame();

    // Right sidebar starts closed.
    assert!(ui.shell(|s, _, _| s.state.inspector_tab.is_none()));
    assert!(!ui.has("desktop.inspector"));

    ui.add_paragraph("e-sidebar");
    ui.select("e-sidebar", 0, 0);
    ui.key("space");
    assert!(ui.panel_shown());
    let panel = captured_panel.borrow().clone().expect("panel handle");

    // Missing tab returns `false` with zero side effects.
    assert!(!ui.app(|cx| panel.open_sidebar_tab("contrib.missing", cx)));
    assert!(ui.shell(|s, _, _| s.state.inspector_tab.is_none()));
    assert!(!ui.has("desktop.inspector"));

    // Registered tab expands the right sidebar and switches to it.
    assert!(ui.app(|cx| panel.open_sidebar_tab(PROBE_TAB, cx)));
    ui.frame();
    assert_eq!(
        ui.shell(|s, _, _| s.state.inspector_tab),
        Some(DocInspectorTab::Contributed(PROBE_TAB))
    );
    assert!(ui.has("desktop.inspector"));
    assert!(ui.has(PROBE_TAB));

    // Switching from another open tab also switches to the target tab.
    ui.shell(|s, _, cx| {
        s.state.inspector_tab = Some(DocInspectorTab::Info);
        cx.notify();
    });
    ui.frame();
    assert!(ui.app(|cx| panel.open_sidebar_tab(PROBE_TAB, cx)));
    ui.frame();
    assert_eq!(
        ui.shell(|s, _, _| s.state.inspector_tab),
        Some(DocInspectorTab::Contributed(PROBE_TAB))
    );
}

#[test]
fn panel_handle_open_sidebar_tab_guards_visibility_close_navigation_split_pane_and_editors_read() {
    use std::cell::Cell;

    const PROBE_TAB: &str = "contrib.probe_guarded";
    let ui = Ui::new();
    let tab_visible = Rc::new(Cell::new(false));
    let tab_visible_cb = tab_visible.clone();
    let action_visible = Rc::new(Cell::new(true));
    let action_visible_cb = action_visible.clone();
    let built_docs: Rc<RefCell<Vec<String>>> = Rc::default();
    let built_docs_cb = built_docs.clone();
    let captured_panel: Rc<RefCell<Option<PanelHandle>>> = Rc::default();
    let captured_cb = captured_panel.clone();

    ui.shell(|shell, _, _| {
        let mut slots = WindowContributions { shell };
        let editors_for_tab = slots.editors();
        let editors_for_action = slots.editors();
        slots.add_sidebar_tab(SidebarTab {
            id: PROBE_TAB,
            label: "Probe",
            label_in: None,
            icon: icons::INFORMATION,
            placement: SidebarTabPlacement::AfterBuiltIn,
            visible: Some(Rc::new(move |scope, cx| {
                // Calling `editors.for_doc(scope, cx)` inside `visible` must not double-lease.
                assert!(editors_for_tab.for_doc(scope, cx).is_some());
                tab_visible_cb.get()
            })),
            build: Rc::new(move |scope, cx| {
                built_docs_cb.borrow_mut().push(scope.doc_id.clone());
                cx.new(|cx| ActionPanel {
                    focus: cx.focus_handle(),
                    swallow: false,
                })
                .into()
            }),
        });
        slots.add_editor_action(EditorAction {
            action: HostAction {
                id: ACTION,
                label: "Note",
                description: "Write a note about the page.",
                group: "Notes",
                icon: icons::INFORMATION.name,
                keywords: &["note"],
                ..HostAction::default()
            },
            format_toolbar: false,
            slash_menu: false,
            empty_paragraph: true,
            edgeless_selection: false,
            code_block_toolbar: false,
            image_block_toolbar: false,
            visible: Some(Rc::new(move |scope, cx| {
                // Calling `editors.for_doc(scope, cx)` inside `visible` must not double-lease.
                assert!(editors_for_action.for_doc(scope, cx).is_some());
                action_visible_cb.get()
            })),
            run: Rc::new(move |event, cx| {
                *captured_cb.borrow_mut() = Some(event.panel.clone());
                Some(
                    cx.new(|cx| ActionPanel {
                        focus: cx.focus_handle(),
                        swallow: false,
                    })
                    .into(),
                )
            }),
        });
    });
    ui.frame();

    let (pane0_id, other_doc) = ui.shell(|s, _, _| {
        let other = (s.state.store.docs.iter())
            .find(|(id, e)| id.as_str() != DOC && !e.meta.trashed)
            .map(|(id, _)| id.clone())
            .unwrap();
        (s.state.split.panes[0].id, other)
    });

    ui.add_paragraph("e-guarded");
    ui.select("e-guarded", 0, 0);
    ui.key("space");
    assert!(ui.panel_shown());
    let panel = captured_panel.borrow().clone().expect("panel handle");

    // 1. Registered tab whose `visible` returns `false` returns `false` with zero side effects.
    assert!(!ui.app(|cx| panel.open_sidebar_tab(PROBE_TAB, cx)));
    assert!(ui.shell(|s, _, _| s.state.inspector_tab.is_none()));
    assert!(!ui.has("desktop.inspector"));

    // 2. Dynamic `EditorAction::visible` flipping to `false` closes the open anchored panel.
    action_visible.set(false);
    ui.frame();
    assert!(!ui.panel_shown());
    action_visible.set(true);
    ui.frame();

    // Re-open anchored panel on pane 0.
    ui.select("e-guarded", 0, 0);
    ui.key("space");
    assert!(ui.panel_shown());
    let panel = captured_panel.borrow().clone().expect("panel handle");
    tab_visible.set(true);

    // 3. Open a second split pane on `other_doc` and focus it; calling `open_sidebar_tab` from
    //    pane 0's `PanelHandle` focuses pane 0 and builds the tab for `DOC`.
    ui.shell(|s, _, cx| {
        s.state
            .open_doc_in_split_with_mode(other_doc.clone(), crate::DocViewMode::Page);
        s.state.split.focus_pane(1);
        cx.notify();
    });
    ui.frame();
    assert_ne!(ui.shell(|s, _, _| s.state.split.active().id), pane0_id);

    // Blocking modal refuses `open_sidebar_tab`.
    ui.shell(|s, _, cx| {
        s.state.quick_search.open = true;
        cx.notify();
    });
    assert!(!ui.app(|cx| panel.open_sidebar_tab(PROBE_TAB, cx)));
    assert!(ui.shell(|s, _, _| s.state.inspector_tab.is_none()));
    ui.shell(|s, _, cx| {
        s.state.quick_search.open = false;
        cx.notify();
    });
    ui.frame();

    // Re-open panel on pane 0 (since modal closed it) and focus pane 1 again.
    ui.shell(|s, _, cx| {
        s.state.split.focus_pane(0);
        cx.notify();
    });
    ui.frame();
    ui.select("e-guarded", 0, 0);
    ui.key("space");
    assert!(ui.panel_shown());
    let panel = captured_panel.borrow().clone().expect("panel handle");
    ui.shell(|s, _, cx| {
        s.state.split.focus_pane(1);
        cx.notify();
    });
    ui.frame();
    assert_ne!(ui.shell(|s, _, _| s.state.split.active().id), pane0_id);

    // 4. `panel.close(cx)` immediately followed by `panel.open_sidebar_tab(...)` still succeeds,
    //    focuses pane 0, and opens the sidebar tab with `DOC`'s scope.
    ui.app(|cx| panel.close(cx));
    assert!(ui.app(|cx| panel.open_sidebar_tab(PROBE_TAB, cx)));
    ui.frame();
    assert_eq!(ui.shell(|s, _, _| s.state.split.active().id), pane0_id);
    assert_eq!(
        ui.shell(|s, _, _| s.state.inspector_tab),
        Some(DocInspectorTab::Contributed(PROBE_TAB))
    );
    assert_eq!(built_docs.borrow().as_slice(), &[DOC.to_owned()]);

    // 5. After pane 0 navigates to another document, the stale `PanelHandle` returns `false`
    //    with zero side effects.
    ui.shell(|s, _, cx| {
        s.state.inspector_tab = None;
        s.state.open_doc_in_active_pane(&other_doc);
        cx.notify();
    });
    ui.frame();
    assert!(!ui.app(|cx| panel.open_sidebar_tab(PROBE_TAB, cx)));
    assert!(ui.shell(|s, _, _| s.state.inspector_tab.is_none()));
}

use super::*;

#[test]
fn sidebar_others_scrolls_import_below_trash_into_view_above_settings_divider() {
    use crate::SidebarSection;

    for (width, height) in [(1280, 800), (1280, 720), (390, 720)] {
        let app = TestShell::at_size(width, height, false);
        if !app.shell(|view, _, _| view.state.sidebar.open) {
            app.click("desktop.topbar.sidebar_toggle");
        }
        app.shell(|view, _, cx| {
            view.state.editor_settings.ask_new_doc_mode = true;
            cx.notify();
        });
        app.frame();
        app.click("desktop.sidebar.new_doc_options");
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.sidebar.menu_new_page"));
            assert!(elements.contains_key("desktop.sidebar.new_edgeless"));
            assert!(!elements.contains_key("desktop.sidebar.menu_import"));
        });
        app.click("desktop.sidebar.new_doc_options");

        // Scroll to bottom with Others expanded: Import sits directly below Trash, with >= 8px
        // bottom clearance inside the scrollable tree, while Settings lives in the top menu
        // right below Journals (signed out).
        app.shell(|view, _, cx| {
            view.state
                .sidebar
                .expanded_sections
                .insert(SidebarSection::Others);
            let max_scroll = view.sidebar_rows().max_scroll();
            view.state.sidebar.scroll_y = max_scroll;
            cx.notify();
        });
        app.frame();
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let trash = elements["desktop.sidebar.trash"].bounds;
            let import = elements["desktop.sidebar.import"].bounds;
            let all_docs = elements["desktop.sidebar.all_docs"].bounds;
            let journals = elements["desktop.sidebar.journals"].bounds;
            let settings = elements["desktop.sidebar.settings"].bounds;
            let scroll = elements["desktop.sidebar.scroll"].bounds;
            for row in [trash, import] {
                assert!(
                    row.y >= scroll.y && row.bottom() <= scroll.bottom(),
                    "{row:?}"
                );
            }
            assert!(import.y > trash.y);
            assert_eq!(import.y, trash.y + trash.height + 2.0);
            assert!(import.y + import.height <= scroll.bottom() - 8.0 + 0.5);
            assert!(journals.y > all_docs.y);
            assert!(settings.y > journals.y);
            assert!(settings.bottom() <= scroll.y);
            assert!(!elements.contains_key("desktop.notifications.trigger"));
        });

        // Clicking Import in Others opens the Import dialog (and closes narrow drawer).
        app.click("desktop.sidebar.import");
        app.shell(|view, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.header.import")
            );
            assert_eq!(view.state.sidebar.open, width >= 700);
        });
    }
}

#[test]
fn sidebar_saves_evidence_when_requested() {
    use crate::{SidebarSection, sidebar_tree::TreeGroup};

    let Some(dir) = std::env::var_os("AFFINE_34E1_EVIDENCE_DIR") else {
        return;
    };
    let phase = std::env::var("AFFINE_34E1_EVIDENCE_PHASE").unwrap_or_else(|_| "after".into());
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create evidence dir");
    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let storage = Rc::new(TestStorage::default());
        let (state, sessions) =
            DesktopAppState::open_local(&storage.updates.0.borrow(), theme, "2026-12-02", 123)
                .expect("local workspace");
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = DesktopShellView::new(state, cx);
                        view.bind_local_workspaces(sessions, storage.clone(), 123, cx);
                        view
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.state
                        .sidebar
                        .expanded_sections
                        .remove(&SidebarSection::Others);
                    for tag in view.state.store.views().tags.iter() {
                        view.state
                            .sidebar
                            .expanded_groups
                            .insert(TreeGroup::Tag(tag.definition.id.clone()));
                    }
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let max_scroll = view.sidebar_rows().max_scroll();
                    view.state.sidebar.scroll_y = max_scroll;
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        let image = app.update(|cx| {
            handle
                .update(cx, |_, window, _| window.render_to_image().expect("render"))
                .expect("desktop shell")
        });
        image
            .save(dir.join(format!("{phase}-sidebar-bottom-{tag}.png")))
            .expect("save sidebar bottom evidence");

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.state
                        .sidebar
                        .expanded_sections
                        .insert(SidebarSection::Others);
                    view.state.sidebar.expanded_groups.clear();
                    view.state.sidebar.scroll_y = 0.0;
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let max_scroll = view.sidebar_rows().max_scroll();
                    view.state.sidebar.scroll_y = max_scroll;
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        let image = app.update(|cx| {
            handle
                .update(cx, |_, window, _| window.render_to_image().expect("render"))
                .expect("desktop shell")
        });
        image
            .save(dir.join(format!("{phase}-sidebar-others-{tag}.png")))
            .expect("save sidebar others evidence");
    }
}

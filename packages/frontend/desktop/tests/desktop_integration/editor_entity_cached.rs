//! Deterministic integration tests for `Entity::cached` on mounted Desktop pane and `PeekView`
//! editors and pure-value `PageSlot` invalidation.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_desktop::{
    DesktopAppState, DesktopShellView, doc_store::ExplorerIconData, register_desktop_fonts,
};
use affine_i18n::Key;
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, HeadlessWindow, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

struct CachedEditorHost {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window: WindowHandle<DesktopShellView>,
    headless: HeadlessWindow,
}

impl CachedEditorHost {
    fn open(theme: ThemeMode, width: u32, height: u32) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let state_cell = RefCell::new(Some(DesktopAppState::seed_showcase(theme, "2026-12-08")));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            let initial = state_cell.borrow_mut().take().expect("initial state");
            let wh = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .expect("desktop window");
            *handle_out.borrow_mut() = Some(wh);
        });
        let window = handle_cell.borrow_mut().take().expect("window handle");
        let headless = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let host = Self {
            platform,
            app,
            window,
            headless,
        };
        // Settle initial mount and PageSlot measurements.
        for _ in 0..3 {
            host.frame();
        }
        host
    }

    fn frame(&self) {
        self.headless.request_frame();
        self.platform.run_until_parked();
    }

    fn update_shell<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> R,
    ) -> R {
        self.app
            .update(|cx| self.window.update(cx, f).expect("update shell"))
    }

    fn reset_stats(&self) {
        self.update_shell(|_, window, _| window.reset_layout_stats());
    }

    fn stats(&self) -> ui::LayoutStats {
        self.update_shell(|_, window, _| window.layout_stats())
    }

    fn snapshot_text(&self, id: &str) -> Option<String> {
        self.update_shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .and_then(|el| el.text.clone())
        })
    }

    fn snapshot_bounds(&self, id: &str) -> Option<ui::harness::SnapshotRect> {
        self.update_shell(|_, window, _| {
            window.frame_snapshot().elements.get(id).map(|el| el.bounds)
        })
    }
}

#[test]
fn steady_shell_repaints_reuse_cached_pane_and_peek_editors_without_reentrancy() {
    let host = CachedEditorHost::open(ThemeMode::Light, 1280, 800);
    let pane_notifies = Rc::new(Cell::new(0usize));
    let pane_notifies_cb = pane_notifies.clone();
    let pane_editor = host.update_shell(|shell, _, _| {
        let pane_id = shell.state.split.active().id;
        shell
            .editor_host()
            .pane_entity(pane_id)
            .expect("mounted pane editor")
    });
    let _pane_sub = host.app.update(|cx| {
        cx.observe(&pane_editor, move |_, _| {
            pane_notifies_cb.set(pane_notifies_cb.get() + 1);
        })
    });

    for step in 0..10 {
        pane_notifies.set(0);
        host.reset_stats();
        host.update_shell(|_, _, cx| cx.notify());
        host.frame();
        let stats = host.stats();
        assert!(
            stats.views_reused >= 1,
            "pane steady frame {step}: cached PlaygroundView must be reused (stats={stats:?})"
        );
        assert_eq!(
            pane_notifies.get(),
            0,
            "pane steady frame {step}: editor must receive zero spurious notifications"
        );
    }

    // Open PeekView and verify steady shell repaints also reuse the cached Peek editor.
    host.update_shell(|shell, _, cx| {
        shell.state.open_peek_view("doc-sync");
        cx.notify();
    });
    for _ in 0..3 {
        host.frame();
    }
    let peek_notifies = Rc::new(Cell::new(0usize));
    let peek_notifies_cb = peek_notifies.clone();
    let peek_editor = host.update_shell(|shell, _, _| {
        shell
            .editor_host()
            .peek_entity()
            .expect("mounted peek editor")
    });
    let _peek_sub = host.app.update(|cx| {
        cx.observe(&peek_editor, move |_, _| {
            peek_notifies_cb.set(peek_notifies_cb.get() + 1);
        })
    });

    for step in 0..5 {
        pane_notifies.set(0);
        peek_notifies.set(0);
        host.reset_stats();
        host.update_shell(|_, _, cx| cx.notify());
        host.frame();
        let stats = host.stats();
        assert!(
            stats.views_reused >= 2,
            "peek steady frame {step}: both pane and peek cached editors must be reused (stats={stats:?})"
        );
        assert_eq!(
            pane_notifies.get(),
            0,
            "peek steady frame {step} pane notify"
        );
        assert_eq!(
            peek_notifies.get(),
            0,
            "peek steady frame {step} peek notify"
        );
    }
}

#[test]
fn cached_editor_invalidates_immediately_on_icon_theme_locale_properties_footer_and_resize() {
    let host = CachedEditorHost::open(ThemeMode::Light, 1280, 800);
    let doc_id = host.update_shell(|shell, _, _| {
        shell
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_owned()
    });
    let pane_notifies = Rc::new(Cell::new(0usize));
    let pane_notifies_cb = pane_notifies.clone();
    let pane_editor = host.update_shell(|shell, _, _| {
        let pane_id = shell.state.split.active().id;
        shell
            .editor_host()
            .pane_entity(pane_id)
            .expect("mounted pane editor")
    });
    let _pane_sub = host.app.update(|cx| {
        cx.observe(&pane_editor, move |_, _| {
            pane_notifies_cb.set(pane_notifies_cb.get() + 1);
        })
    });

    // 1. Doc icon changes must immediately invalidate doc_icon slot (no stale content=0).
    for (label, next_icon, expected_snap, expected_text) in [
        (
            "set emoji icon",
            Some(ExplorerIconData::emoji("🚀")),
            "desktop.page_header.icon",
            "🚀",
        ),
        (
            "switch emoji icon",
            Some(ExplorerIconData::emoji("🔥")),
            "desktop.page_header.icon",
            "🔥",
        ),
        (
            "clear icon",
            None,
            "desktop.page_header.add_icon",
            "Add icon",
        ),
    ] {
        host.reset_stats();
        host.update_shell(|shell, _, cx| {
            assert!(shell.state.store.set_doc_icon(&doc_id, next_icon.as_ref()));
            cx.notify();
        });
        host.frame();
        let stats = host.stats();
        assert!(
            stats.views_built >= 2,
            "{label}: doc icon change must rebuild cached editor on frame 1 (stats={stats:?})"
        );
        assert_eq!(
            host.snapshot_text(expected_snap).as_deref(),
            Some(expected_text),
            "{label}: updated icon/add-icon text must appear immediately"
        );
    }

    // 2. Theme change must immediately rebuild cached editor on frame 1.
    host.reset_stats();
    host.update_shell(|shell, _, cx| {
        shell.state.theme = ThemeMode::Dark;
        cx.notify();
    });
    host.frame();
    let stats = host.stats();
    assert!(
        stats.views_built >= 2,
        "theme change must invalidate cached editor (stats={stats:?})"
    );

    // 3. Locale change must immediately update localized slot text on frame 1.
    host.reset_stats();
    host.update_shell(|shell, _, cx| {
        shell.state.display_language = "zh-Hans".into();
        cx.notify();
    });
    host.frame();
    let stats = host.stats();
    assert!(
        stats.views_built >= 2,
        "locale change must invalidate cached editor (stats={stats:?})"
    );
    let zh_add_icon = Key::DocPageHeaderAddIcon.t(Locale::ZhHans);
    assert_eq!(
        host.snapshot_text("desktop.page_header.add_icon")
            .as_deref(),
        Some(zh_add_icon),
        "localized add_icon label must update immediately"
    );

    // Restore English for deterministic checks below.
    host.update_shell(|shell, _, cx| {
        shell.state.display_language = "en".into();
        shell.state.theme = ThemeMode::Light;
        cx.notify();
    });
    host.frame();
    host.frame();

    // 4. Expanding properties table and toggling a tag must update immediately, then re-cache.
    let toggle_bounds = host
        .snapshot_bounds("desktop.page_header.properties_toggle")
        .expect("properties toggle");
    pane_notifies.set(0);
    host.headless.simulate_click(point(
        px(toggle_bounds.x + toggle_bounds.width / 2.0),
        px(toggle_bounds.y + toggle_bounds.height / 2.0),
    ));
    host.frame();
    assert!(
        host.snapshot_bounds("desktop.page_header.properties")
            .is_some(),
        "properties table must expand immediately"
    );
    host.frame();
    pane_notifies.set(0);
    host.reset_stats();
    host.update_shell(|_, _, cx| cx.notify());
    host.frame();
    assert!(
        host.stats().views_reused >= 1 && pane_notifies.get() == 0,
        "steady frame with expanded properties table must hit Entity::cached"
    );

    // 5. Expanding page footer must update toggle label immediately, then re-cache.
    if let Some(footer_toggle) = host.snapshot_bounds("desktop.page_footer.toggle") {
        let before = host.snapshot_text("desktop.page_footer.toggle");
        host.headless.simulate_click(point(
            px(footer_toggle.x + footer_toggle.width / 2.0),
            px(footer_toggle.y + footer_toggle.height / 2.0),
        ));
        host.frame();
        let after = host.snapshot_text("desktop.page_footer.toggle");
        assert_ne!(before, after, "footer toggle label must flip immediately");
        host.frame();
        pane_notifies.set(0);
        host.reset_stats();
        host.update_shell(|_, _, cx| cx.notify());
        host.frame();
        assert!(
            host.stats().views_reused >= 1 && pane_notifies.get() == 0,
            "steady frame with expanded footer must hit Entity::cached"
        );
    }

    // 6. Collapsing sidebar resizes pane bounds synchronously on frame 1, then re-caches.
    let width_before = host.update_shell(|shell, window, cx| {
        let pane_id = shell.state.split.active().id;
        let editor = shell.editor_host().pane_entity(pane_id).expect("editor");
        let (_, rect_size) = editor.read(cx).canvas_rect(window);
        f32::from(rect_size.width)
    });
    host.update_shell(|shell, _, cx| {
        shell.state.sidebar.open = false;
        cx.notify();
    });
    host.frame();
    let width_after = host.update_shell(|shell, window, cx| {
        let pane_id = shell.state.split.active().id;
        let editor = shell.editor_host().pane_entity(pane_id).expect("editor");
        let (_, rect_size) = editor.read(cx).canvas_rect(window);
        f32::from(rect_size.width)
    });
    assert!(
        width_after > width_before + 100.0,
        "collapsing sidebar must widen cached editor on frame 1: before={width_before}, after={width_after}"
    );
    host.frame();
    pane_notifies.set(0);
    host.reset_stats();
    host.update_shell(|_, _, cx| cx.notify());
    host.frame();
    assert!(
        host.stats().views_reused >= 1 && pane_notifies.get() == 0,
        "steady frame after resize must hit Entity::cached"
    );
}

#[test]
fn same_pane_duplicate_doc_tabs_rebind_header_slots_on_tab_switch() {
    let host = CachedEditorHost::open(ThemeMode::Light, 1280, 800);
    let doc_id = host.update_shell(|shell, _, _| {
        shell
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_owned()
    });

    // Open a second tab in the same pane showing the exact same document.
    host.update_shell(|shell, _, cx| {
        let ws_id = shell.state.store.active_workspace().id.clone();
        let scope =
            affine_client::Scope::new(affine_store::LOCAL_USER_ID, "https://app.affine.pro", ws_id);
        shell.state.split.active_mut().open_tab(
            scope,
            affine_desktop::DesktopRoute::AllDocs,
            affine_desktop::DocViewMode::Page,
        );
        shell.state.open_doc_in_active_pane(&doc_id);
        assert_eq!(shell.state.split.active().tabs.len(), 2);
        assert_eq!(
            shell.state.split.active().tabs[0].route,
            affine_desktop::DesktopRoute::Doc(doc_id.clone())
        );
        assert_eq!(
            shell.state.split.active().tabs[1].route,
            affine_desktop::DesktopRoute::Doc(doc_id.clone())
        );
        assert_ne!(
            shell.state.split.active().tabs[0].id,
            shell.state.split.active().tabs[1].id
        );
        cx.notify();
    });
    host.frame();
    host.frame();

    // Clicking properties toggle on Tab 2 must expand Tab 2's properties table.
    let toggle_bounds = host
        .snapshot_bounds("desktop.page_header.properties_toggle")
        .expect("tab 2 properties toggle");
    host.headless.simulate_click(point(
        px(toggle_bounds.x + toggle_bounds.width / 2.0),
        px(toggle_bounds.y + toggle_bounds.height / 2.0),
    ));
    host.frame();
    assert!(
        host.snapshot_bounds("desktop.page_header.properties")
            .is_some(),
        "tab 2 properties toggle must open tab 2 properties table"
    );

    // Clicking Add icon on Tab 2 must pass overlay.is_current and open Icon Picker.
    let add_icon_bounds = host
        .snapshot_bounds("desktop.page_header.add_icon")
        .expect("tab 2 add_icon");
    host.headless.simulate_click(point(
        px(add_icon_bounds.x + add_icon_bounds.width / 2.0),
        px(add_icon_bounds.y + add_icon_bounds.height / 2.0),
    ));
    host.frame();
    assert!(
        host.snapshot_bounds("desktop.page_header.icon_picker")
            .is_some(),
        "tab 2 add_icon must open icon picker for tab 2"
    );

    // Switching back to Tab 1 must show Tab 1's own closed properties table.
    host.update_shell(|shell, _, cx| {
        shell.state.split.active_mut().select_tab(0);
        cx.notify();
    });
    host.frame();
    assert!(
        host.snapshot_bounds("desktop.page_header.properties")
            .is_none(),
        "tab 1 properties table must remain closed after tab 2 expanded"
    );
}

#[test]
fn closing_pane_zero_promotes_pane_one_and_updates_cached_property_slot_ids() {
    let host = CachedEditorHost::open(ThemeMode::Light, 1440, 800);
    let doc_id = host.update_shell(|shell, _, _| {
        shell
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_owned()
    });

    // Open a split pane and expand Pane 1's properties table.
    host.update_shell(|shell, _, cx| {
        shell.state.open_doc_in_split(&doc_id);
        assert_eq!(shell.state.split.panes.len(), 2);
        cx.notify();
    });
    host.frame();
    host.frame();

    let pane1_toggle = host
        .snapshot_bounds("desktop.pane.1.page_header.properties_toggle")
        .expect("pane 1 properties toggle");
    host.headless.simulate_click(point(
        px(pane1_toggle.x + pane1_toggle.width / 2.0),
        px(pane1_toggle.y + pane1_toggle.height / 2.0),
    ));
    host.frame();
    assert!(
        host.snapshot_bounds("desktop.pane.1.page_header.properties")
            .is_some(),
        "pane 1 properties table must expand under pane.1 snapshot ID"
    );

    // Close Pane 0 so Pane 1 is promoted to pane_idx = 0.
    host.update_shell(|shell, _, cx| {
        assert!(shell.state.split.close_pane(0));
        assert_eq!(shell.state.split.panes.len(), 1);
        cx.notify();
    });
    host.frame();
    assert!(
        host.snapshot_bounds("desktop.page_header.properties")
            .is_some(),
        "promoted pane must immediately re-key CachedPropertyRows to pane_idx=0 snapshot ID"
    );
    assert!(
        host.snapshot_bounds("desktop.pane.1.page_header.properties")
            .is_none(),
        "stale pane.1 properties snapshot ID must be gone after promotion"
    );
}

#[test]
fn empty_non_template_doc_with_starter_bar_reuses_cached_editor_on_steady_repaints() {
    let host = CachedEditorHost::open(ThemeMode::Light, 1280, 800);
    host.update_shell(|shell, _, cx| {
        let empty_id = shell
            .state
            .create_new_doc(affine_store::directory::DocMode::Page);
        shell.state.open_doc_in_active_pane(&empty_id);
        cx.notify();
    });
    for _ in 0..3 {
        host.frame();
    }
    assert!(
        host.snapshot_bounds("desktop.page_footer.starter_bar")
            .is_some(),
        "empty non-template doc must mount StarterBar"
    );

    let pane_notifies = Rc::new(Cell::new(0usize));
    let pane_notifies_cb = pane_notifies.clone();
    let pane_editor = host.update_shell(|shell, _, _| {
        let pane_id = shell.state.split.active().id;
        shell
            .editor_host()
            .pane_entity(pane_id)
            .expect("mounted pane editor")
    });
    let _pane_sub = host.app.update(|cx| {
        cx.observe(&pane_editor, move |_, _| {
            pane_notifies_cb.set(pane_notifies_cb.get() + 1);
        })
    });

    for step in 0..5 {
        pane_notifies.set(0);
        host.reset_stats();
        host.update_shell(|_, _, cx| cx.notify());
        host.frame();
        let stats = host.stats();
        assert!(
            stats.views_reused >= 1 && stats.views_built == 1,
            "empty doc steady frame {step}: cached PlaygroundView with StarterBar must be reused (stats={stats:?})"
        );
        assert_eq!(
            pane_notifies.get(),
            0,
            "empty doc steady frame {step}: editor must receive zero spurious notifications"
        );
    }
}

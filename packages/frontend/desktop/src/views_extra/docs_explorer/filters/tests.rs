use std::rc::Rc;

use affine_client::domain::CollectionRule;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform, HeadlessWindow,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Window, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use crate::{DesktopAppState, DesktopShellView, WorkspaceKind, register_desktop_fonts};

struct FilterShell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
    platform: Rc<HeadlessPlatform>,
}

impl FilterShell {
    fn open(state: DesktopAppState) -> Self {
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
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        let shell = Self {
            app,
            handle,
            window,
            platform,
        };
        shell.frame();
        shell
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop shell"))
    }

    fn contains(&self, id: &str) -> bool {
        self.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn text(&self, id: &str) -> Option<String> {
        self.shell(|_, window, _| window.frame_snapshot().elements.get(id)?.text.clone())
    }

    fn doc_ids(&self) -> Vec<String> {
        self.shell(|_, window, _| {
            let ids: std::collections::BTreeSet<String> = window
                .frame_snapshot()
                .elements
                .keys()
                .filter_map(|id| {
                    ui::harness::local_id_of(id)
                        .strip_prefix("desktop.list.doc.")
                        .map(str::to_owned)
                })
                .collect();
            ids.into_iter().collect()
        })
    }

    fn click(&self, id: &str) {
        let position = self.shell(|_, window, _| {
            let area = window
                .frame_snapshot()
                .elements
                .get(id)
                .unwrap_or_else(|| panic!("missing element {id}"))
                .bounds;
            point(
                px(area.x + area.width / 2.0),
                px(area.y + area.height / 2.0),
            )
        });
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }));
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
            }));
        self.frame();
    }
}

#[test]
fn add_filter_menu_shows_shared_after_favorite_in_local_and_cloud_workspaces() {
    for kind in [WorkspaceKind::Local, WorkspaceKind::Cloud] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let idx = state.store.active_workspace_idx;
        state.store.workspaces[idx].kind = kind;
        let shell = FilterShell::open(state);
        shell.click("desktop.sidebar.all_docs");
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        assert_eq!(
            shell
                .text("desktop.explorer.filters.menu.item.0")
                .as_deref(),
            Some("Favourited"),
            "{kind:?}"
        );
        assert_eq!(
            shell
                .text("desktop.explorer.filters.menu.item.1")
                .as_deref(),
            Some("Shared"),
            "{kind:?}"
        );
    }
}

#[test]
fn shared_filter_defaults_to_true_and_live_filters_published_docs() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let idx = state.store.active_workspace_idx;
    state.store.workspaces[idx].kind = WorkspaceKind::Cloud;
    let workspace = state.store.active_workspace().id.clone();
    state
        .store
        .set_shared_docs(&workspace, ["doc-arch".into()].into());
    let shell = FilterShell::open(state);
    shell.click("desktop.sidebar.all_docs");
    let all_docs = shell.doc_ids();
    assert!(all_docs.contains(&"doc-arch".to_owned()));
    assert!(all_docs.contains(&"doc-sync".to_owned()));

    shell.click("desktop.explorer.pinned.add");
    shell.click("desktop.explorer.pinned.filter");
    // Choosing `Shared` adds `("shared", "is", "true")` and opens its `True` / `False` value menu.
    shell.click("desktop.explorer.filters.menu.item.1");
    assert_eq!(
        shell.text("desktop.explorer.filters.filter.0").as_deref(),
        Some("Shared")
    );
    assert_eq!(
        shell
            .text("desktop.explorer.filters.filter.method.0")
            .as_deref(),
        Some("is")
    );
    assert_eq!(
        shell
            .text("desktop.explorer.filters.filter.value.0")
            .as_deref(),
        Some("True")
    );
    assert_eq!(
        shell
            .text("desktop.explorer.filters.menu.item.0")
            .as_deref(),
        Some("True")
    );
    assert_eq!(
        shell
            .text("desktop.explorer.filters.menu.item.1")
            .as_deref(),
        Some("False")
    );
    assert_eq!(shell.doc_ids(), vec!["doc-arch".to_owned()]);

    // Clicking the `is` method segment opens the single-item `is` menu and preserves the value.
    shell.click("desktop.explorer.filters.filter.method.0");
    assert_eq!(
        shell
            .text("desktop.explorer.filters.menu.item.0")
            .as_deref(),
        Some("is")
    );
    assert!(!shell.contains("desktop.explorer.filters.menu.item.1"));
    shell.click("desktop.explorer.filters.menu.item.0");
    assert_eq!(
        shell
            .text("desktop.explorer.filters.filter.value.0")
            .as_deref(),
        Some("True")
    );

    // Live publication updates immediately refresh the filtered All Docs list.
    shell.shell(|view, _, cx| {
        assert!(
            view.state
                .store
                .set_doc_shared(&workspace, "doc-sync", true)
        );
        cx.notify();
    });
    shell.frame();
    assert_eq!(
        shell.doc_ids(),
        vec!["doc-arch".to_owned(), "doc-sync".to_owned()]
    );

    // Switching the value to `False` shows only unpublished documents.
    shell.click("desktop.explorer.filters.filter.value.0");
    shell.click("desktop.explorer.filters.menu.item.1");
    assert_eq!(
        shell
            .text("desktop.explorer.filters.filter.value.0")
            .as_deref(),
        Some("False")
    );
    let expected_unshared: Vec<String> = all_docs
        .into_iter()
        .filter(|id| id != "doc-arch" && id != "doc-sync")
        .collect();
    assert_eq!(shell.doc_ids(), expected_unshared);
}

#[test]
fn collection_editor_displays_edits_and_removes_shared_filter_rule() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let idx = state.store.active_workspace_idx;
    state.store.workspaces[idx].kind = WorkspaceKind::Cloud;
    let workspace = state.store.active_workspace().id.clone();
    state
        .store
        .set_shared_docs(&workspace, ["doc-arch".into()].into());
    assert!(state.store.create_collection("Published"));
    let col_id = state
        .store
        .collections
        .last()
        .expect("created collection")
        .id
        .clone();
    let shell = FilterShell::open(state);
    shell.shell(|view, _, cx| {
        assert!(view.state.open_collection_editor(&col_id, None));
        cx.notify();
    });
    shell.frame();
    shell.click("desktop.collection_editor.mode.rules");
    shell.click("desktop.collection_editor.add_filter");
    shell.click("desktop.collection_editor.menu.item.1");
    shell.click("desktop.collection_editor.save");

    // Re-open the persisted rule-based collection and verify display + editing + removal.
    shell.shell(|view, _, cx| {
        let saved = view
            .state
            .store
            .collections
            .iter()
            .find(|c| c.id == col_id)
            .expect("saved collection");
        assert_eq!(saved.rules.len(), 1);
        let CollectionRule::Filter(rule) = &saved.rules[0] else {
            panic!("expected filter rule");
        };
        assert_eq!(
            (
                rule.params().kind.as_str(),
                rule.params().key.as_str(),
                rule.params().method.as_str(),
                rule.params().value.as_deref(),
            ),
            ("system", "shared", "is", Some("true"))
        );
        assert!(view.state.open_collection_editor(&col_id, None));
        cx.notify();
    });
    shell.frame();
    assert_eq!(
        shell.text("desktop.collection_editor.filter.0").as_deref(),
        Some("Shared")
    );
    assert_eq!(
        shell
            .text("desktop.collection_editor.filter.method.0")
            .as_deref(),
        Some("is")
    );
    assert_eq!(
        shell
            .text("desktop.collection_editor.filter.value.0")
            .as_deref(),
        Some("True")
    );

    shell.click("desktop.collection_editor.filter.method.0");
    assert_eq!(
        shell
            .text("desktop.collection_editor.menu.item.0")
            .as_deref(),
        Some("is")
    );
    shell.click("desktop.collection_editor.menu.item.0");

    shell.click("desktop.collection_editor.filter.value.0");
    shell.click("desktop.collection_editor.menu.item.1");
    assert_eq!(
        shell
            .text("desktop.collection_editor.filter.value.0")
            .as_deref(),
        Some("False")
    );
    shell.click("desktop.collection_editor.save");

    shell.shell(|view, _, cx| {
        let saved = view
            .state
            .store
            .collections
            .iter()
            .find(|c| c.id == col_id)
            .expect("saved collection");
        assert_eq!(saved.rules.len(), 1);
        let CollectionRule::Filter(rule) = &saved.rules[0] else {
            panic!("expected filter rule");
        };
        assert_eq!(
            (
                rule.params().kind.as_str(),
                rule.params().key.as_str(),
                rule.params().method.as_str(),
                rule.params().value.as_deref(),
            ),
            ("system", "shared", "is", Some("false"))
        );
        assert!(view.state.open_collection_editor(&col_id, None));
        cx.notify();
    });
    shell.frame();
    shell.click("desktop.collection_editor.filter.remove.0");
    assert!(!shell.contains("desktop.collection_editor.filter.0"));
}

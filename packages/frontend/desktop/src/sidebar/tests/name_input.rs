use super::*;
use crate::DesktopRoute;

#[test]
fn sidebar_new_tag_selects_the_default_and_submits_it_on_enter_or_outside_press() {
    for submit_with_enter in [true, false] {
        let app = TestShell::new();
        app.open_tag_input();
        app.input(|handler| {
            assert_eq!(
                handler.text_for_range(0..7, &mut None).as_deref(),
                Some("New tag")
            );
            assert_eq!(handler.selected_text_range(false).unwrap().range, 0..7);
        });
        if submit_with_enter {
            app.key("enter");
        } else {
            app.window.simulate_click(point(px(1050.0), px(560.0)));
            app.frame();
        }
        assert!(!app.name_is_open());
        app.shell(|view, _, _| {
            assert!(
                view.state
                    .sidebar
                    .expanded_sections
                    .contains(&SidebarSection::Tags)
            );
        });
        let reopened = app.reopen();
        assert_eq!(
            reopened
                .store
                .views()
                .tags
                .iter()
                .filter(|tag| tag.definition.name == "New tag")
                .count(),
            1
        );
    }
}

#[test]
fn sidebar_escape_cancels_new_tag_and_outside_press_commits_changed_doc_name() {
    let app = TestShell::new();
    let (updated_at, tag_count) = app.shell(|view, _, _| {
        (
            view.state
                .store
                .get_doc("doc-arch")
                .unwrap()
                .meta
                .updated_at_ms,
            view.state.store.views().tags.len(),
        )
    });
    app.open_tag_input();
    app.key("escape");
    assert!(!app.name_is_open());
    app.right_click("desktop.sidebar.fav.doc-arch");
    app.click("desktop.sidebar.tree_menu.rename");
    app.window.simulate_click(point(px(1050.0), px(560.0)));
    app.frame();
    app.shell(|view, _, _| {
        assert_eq!(
            view.state
                .store
                .get_doc("doc-arch")
                .unwrap()
                .meta
                .updated_at_ms,
            updated_at
        );
    });
    app.right_click("desktop.sidebar.fav.doc-arch");
    app.click("desktop.sidebar.tree_menu.rename");
    app.key("a");
    app.window.simulate_click(point(px(1050.0), px(560.0)));
    app.frame();
    assert!(!app.name_is_open());

    let reopened = app.reopen();
    assert_eq!(reopened.store.views().tags.len(), tag_count);
    assert_eq!(reopened.store.get_doc("doc-arch").unwrap().meta.title, "a");
}

#[test]
fn sidebar_document_rename_with_trailing_space_does_not_write_on_enter() {
    assert_trailing_space_does_not_write(|app| app.key("enter"));
}

#[test]
fn sidebar_document_rename_with_trailing_space_does_not_write_on_outside_press() {
    assert_trailing_space_does_not_write(|app| {
        app.window.simulate_click(point(px(1050.0), px(560.0)));
        app.frame();
    });
}

fn assert_trailing_space_does_not_write(submit: impl FnOnce(&TestShell)) {
    let app = TestShell::new();
    let doc_state = || {
        app.shell(|view, _, _| {
            let meta = &view.state.store.get_doc("doc-arch").unwrap().meta;
            (
                meta.title.clone(),
                view.state.logical_clock_ms,
                meta.updated_at_ms,
            )
        })
    };
    let before = doc_state();
    assert_eq!(before.0.trim(), before.0);
    app.right_click("desktop.sidebar.fav.doc-arch");
    app.click("desktop.sidebar.tree_menu.rename");
    app.input(|handler| handler.replace_text_in_range(None, &format!("{} ", before.0)));
    submit(&app);
    assert!(!app.name_is_open());
    assert_eq!(doc_state(), before);
}

pub(super) fn assert_collection_prompt_open(app: &TestShell) {
    assert!(!app.name_is_open());
    app.shell(|view, window, _| {
        assert!(view.collection_prompt.is_some());
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.collection_prompt")
        );
    });
}

pub(super) fn assert_collection_created_and_opened(app: &TestShell, name: &str) {
    app.shell(|view, _, _| {
        assert!(
            view.state
                .sidebar
                .expanded_sections
                .contains(&SidebarSection::Collections)
        );
        let created = view
            .state
            .store
            .collections
            .iter()
            .find(|row| row.name == name)
            .expect("created collection");
        assert_eq!(
            view.state.split.active().active_route(),
            &DesktopRoute::Collection(created.id.clone()),
        );
    });
}

#[test]
fn sidebar_collections_add_opens_collection_prompt_guards_readonly_and_navigates() {
    let app = TestShell::new();
    app.shell(|view, _, cx| {
        view.state
            .sidebar
            .expanded_sections
            .insert(SidebarSection::Collections);
        cx.notify();
    });
    app.frame();
    let before_count = app.shell(|view, _, _| view.state.store.collections.len());

    app.hover("desktop.sidebar.sec.collections");
    app.click("desktop.sidebar.sec.collections.add");
    assert!(!app.name_is_open());
    app.shell(|view, window, _| {
        let elements = &window.frame_snapshot().elements;
        for id in [
            "desktop.collection_prompt",
            "desktop.collection_prompt.close",
            "desktop.collection_prompt.input",
            "desktop.collection_prompt.cancel",
            "desktop.collection_prompt.save",
        ] {
            assert!(elements.contains_key(id), "missing {id}");
        }
        assert!(!elements["desktop.collection_prompt.save"].interactive);
        assert!(view.collection_prompt.is_some());
        assert!(elements["desktop.collection_prompt"].bounds.width <= 462.0);
    });

    app.input(|handler| handler.replace_text_in_range(None, "   "));
    app.key("enter");
    app.shell(|view, _, _| {
        assert!(view.collection_prompt.is_some());
        assert_eq!(view.state.store.collections.len(), before_count);
    });

    app.key("escape");
    app.shell(|view, window, _| {
        assert!(view.collection_prompt.is_none());
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.collection_prompt")
        );
        assert_eq!(view.state.store.collections.len(), before_count);
    });

    app.hover("desktop.sidebar.sec.collections");
    app.click("desktop.sidebar.sec.collections.add");
    app.input(|handler| handler.replace_text_in_range(None, "Research Vault"));
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(elements["desktop.collection_prompt.save"].interactive);
        let violations = ui::audit_frame_snapshot(window.frame_snapshot());
        assert!(violations.is_empty(), "{violations:?}");
    });
    app.click("desktop.collection_prompt.save");
    app.shell(|view, _, _| {
        assert!(view.collection_prompt.is_none());
        let created = view
            .state
            .store
            .collections
            .iter()
            .find(|row| row.name == "Research Vault")
            .expect("created collection");
        assert_eq!(
            view.state.split.active().active_route(),
            &DesktopRoute::Collection(created.id.clone()),
        );
    });

    app.shell(|view, _, cx| {
        let store = &mut view.state.store;
        store.set_workspace_frozen(Some(store.active_workspace().id.clone()));
        assert!(view.is_workspace_readonly());
        cx.notify();
    });
    app.frame();
    app.hover("desktop.sidebar.sec.collections");
    app.click("desktop.sidebar.sec.collections.add");
    app.shell(|view, _, _| assert!(view.collection_prompt.is_none()));
}

#[test]
fn collection_prompt_reconciles_workspace_modal_mutex_blocks_shortcuts_and_guards_repeats() {
    let app = TestShell::new();
    app.shell(|view, _, cx| {
        view.state
            .navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        view.state
            .sidebar
            .expanded_sections
            .insert(SidebarSection::Collections);
        cx.notify();
    });
    app.frame();

    // 1. Open prompt: blocks copy-link shortcut, protects tab commands, and ignores held Escape.
    app.hover("desktop.sidebar.sec.collections");
    app.click("desktop.sidebar.sec.collections.add");
    app.shell(|view, _, cx| {
        assert!(view.collection_prompt.is_some());
        assert!(view.tab_input_needs_protection(cx));
        assert!(cx.read_from_clipboard().is_none());
    });
    let capture_shortcut = if cfg!(target_os = "macos") {
        "cmd-shift-c"
    } else {
        "ctrl-shift-c"
    };
    app.key(capture_shortcut);
    app.window
        .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
            keystroke: ui::Keystroke::parse("escape").expect("escape key"),
            is_held: true,
            prefer_character_input: false,
        }));
    app.frame();
    app.shell(|view, _, cx| {
        assert!(view.collection_prompt.is_some());
        assert!(cx.read_from_clipboard().is_none());
    });

    // 2. Switching workspaces blocks cross-workspace confirm writes and reconciles on frame.
    app.input(|handler| handler.replace_text_in_range(None, "Cross WS"));
    let ws0_count = app.shell(|view, _, _| view.state.store.collections.len());
    app.shell(|view, window, cx| {
        view.state.switch_workspace(1);
        let ws1_before = view.state.store.collections.len();
        view.confirm_collection_prompt(window, cx);
        assert!(view.collection_prompt.is_none());
        assert_eq!(view.state.store.collections.len(), ws1_before);
        view.state.switch_workspace(0);
        assert_eq!(view.state.store.collections.len(), ws0_count);
    });
    app.frame();

    app.hover("desktop.sidebar.sec.collections");
    app.click("desktop.sidebar.sec.collections.add");
    app.shell(|view, _, cx| {
        assert!(view.collection_prompt.is_some());
        view.state.switch_workspace(1);
        cx.notify();
    });
    app.frame();
    app.shell(|view, _, cx| {
        assert!(view.collection_prompt.is_none());
        view.state.switch_workspace(0);
        cx.notify();
    });
    app.frame();

    // 3. Opening Settings reconciles away the prompt without overlapping dialogs.
    app.hover("desktop.sidebar.sec.collections");
    app.click("desktop.sidebar.sec.collections.add");
    app.shell(|view, window, cx| {
        assert!(view.collection_prompt.is_some());
        view.open_settings(window, cx);
    });
    app.frame();
    app.shell(|view, window, cx| {
        assert!(view.collection_prompt.is_none());
        assert!(view.state.modal.is_some());
        view.dismiss_modal(window, cx);
    });
    app.frame();

    // 4. Out-of-bounds target pane and deleted rename target are handled safely.
    app.shell(|view, window, cx| {
        view.open_collection_prompt(None, Some(99), window, cx);
        assert!(view.collection_prompt.is_some());
    });
    app.frame();
    app.input(|handler| handler.replace_text_in_range(None, "Safe Pane"));
    app.key("enter");
    assert_collection_created_and_opened(&app, "Safe Pane");

    app.shell(|view, window, cx| {
        let target_id = view
            .state
            .store
            .collections
            .iter()
            .find(|c| c.name == "Safe Pane")
            .expect("safe pane collection")
            .id
            .clone();
        view.open_collection_prompt(Some(target_id.clone()), None, window, cx);
        assert!(view.collection_prompt.is_some());
        assert!(view.state.store.delete_collection(&target_id));
        cx.notify();
    });
    app.frame();
    app.shell(|view, _, _| assert!(view.collection_prompt.is_none()));
}

#[test]
fn sidebar_new_tag_saves_caret_insertions_and_clipboard_edits() {
    let app = TestShell::new();
    app.open_tag_input();
    for key in [
        "a", "b", "left", "shift-x", "ctrl-a", "ctrl-c", "ctrl-x", "ctrl-v", "enter",
    ] {
        app.key(key);
    }
    assert!(!app.name_is_open());
    let reopened = app.reopen();
    assert!(
        reopened
            .store
            .tag_colors
            .keys()
            .any(|id| reopened.store.tag_label(id) == "aXb")
    );
}

#[test]
fn sidebar_new_tag_handles_ime_before_submitting() {
    let app = TestShell::new();
    app.open_tag_input();
    app.key("a");
    app.input(|handler| handler.replace_and_mark_text_in_range(None, "zhong", Some(5..5)));
    app.key("escape");
    assert!(app.name_is_open());
    app.input(|handler| {
        assert_eq!(handler.marked_text_range(), None);
        assert_eq!(
            handler.text_for_range(0..10, &mut None).as_deref(),
            Some("a")
        );
        handler.replace_and_mark_text_in_range(None, "中文", Some(2..2));
    });
    app.key("enter");
    assert!(app.name_is_open());
    app.input(|handler| {
        assert_eq!(handler.marked_text_range(), Some(1..3));
        handler.replace_text_in_range(None, "中文");
    });
    app.key("enter");
    assert!(!app.name_is_open());
    let reopened = app.reopen();
    assert!(
        reopened
            .store
            .tag_colors
            .keys()
            .any(|id| reopened.store.tag_label(id) == "a中文")
    );
}

#[test]
fn sidebar_document_rename_accepts_platform_text_after_right_click() {
    let app = TestShell::new();
    let doc_id = app.shell(|view, _, _| view.state().store.favorite_docs()[0].id.clone());
    app.right_click(&format!("desktop.sidebar.fav.{doc_id}"));
    app.click("desktop.sidebar.tree_menu.rename");
    app.input(|handler| handler.replace_text_in_range(None, "中文标题"));
    app.key("enter");
    assert!(!app.name_is_open());
    assert_eq!(
        app.reopen()
            .store
            .get_doc(&doc_id)
            .expect("persisted document")
            .meta
            .title,
        "中文标题",
    );
}

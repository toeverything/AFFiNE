use super::*;

#[test]
fn sidebar_doc_menu_runs_document_commands() {
    use crate::DesktopRoute;

    for command in [FAVORITE, OPEN_TAB, OPEN_SPLIT, DUPLICATE, ADD_LINKED_DOC] {
        let app = TestShell::new();
        let (id, tabs, count, refs) = app.shell(|view, _, _| {
            let state = view.state();
            let doc = state.store.favorite_docs()[0];
            (
                doc.id.clone(),
                state.split.panes[0].tabs.len(),
                state.store.docs.len(),
                doc.outgoing_refs.clone(),
            )
        });
        let sibling = if command == ADD_LINKED_DOC {
            let sibling = app.shell(|view, _, cx| {
                let pane = view.state.split.active().id;
                view.state
                    .open_doc_in_split_with_mode(id.clone(), crate::split_view::DocViewMode::Page);
                cx.notify();
                pane
            });
            app.frame();
            Some(sibling)
        } else {
            None
        };
        app.hover(&format!("desktop.sidebar.fav.{id}"));
        app.click("desktop.sidebar.node.more");
        app.click(command);
        let state = app.reopen();
        let doc = state.store.get_doc(&id).expect("source document");
        match command {
            FAVORITE => assert!(!doc.meta.is_favorite),
            DUPLICATE => {
                assert_eq!(state.store.docs.len(), count + 1);
                assert!(state.store.docs.values().any(|copy| {
                    copy.meta.id != id && copy.meta.title == format!("{}(1)", doc.meta.title)
                }));
            }
            ADD_LINKED_DOC => {
                use blocksuite_playground_doc::read::BlockContent;

                assert_eq!(state.store.docs.len(), count + 1);
                let child = app.shell(|view, _, _| {
                    view.state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .expect("new page is open")
                        .to_owned()
                });
                assert_ne!(id, child);
                assert!(!refs.contains(&child));
                app.shell(|view, _, cx| {
                    let editor = view
                        .editor_host()
                        .pane_entity(sibling.expect("sibling pane"))
                        .expect("mounted parent editor");
                    let snapshot = editor.read(cx).page_snapshot().expect("parent snapshot");
                    assert!(
                        blocksuite_playground_doc::refs::extract_outbound_doc_refs(snapshot)
                            .iter()
                            .any(|edge| edge.target_doc_id == child)
                    );
                });
                assert!(
                    doc.meta.outgoing_refs.contains(&child),
                    "persisted links: {:?}",
                    doc.meta.outgoing_refs
                );
                let page = state.store.get_doc(&child).expect("saved page");
                assert!(!page.meta.trashed);
                let root = page.snapshot().root.as_ref().expect("page root");
                assert!(
                    matches!(&root.content, BlockContent::Page { title } if title.plain.is_empty())
                );
            }
            OPEN_TAB => app.shell(|view, _, _| {
                let pane = &view.state().split.panes[0];
                assert_eq!(pane.tabs.len(), tabs + 1);
                assert_eq!(pane.active_route(), &DesktopRoute::Doc(id.clone()));
            }),
            OPEN_SPLIT => app.shell(|view, _, _| {
                let split = &view.state().split;
                assert!(split.is_split());
                assert_eq!(
                    split.active().active_route(),
                    &DesktopRoute::Doc(id.clone())
                );
            }),
            _ => unreachable!(),
        }
    }
}

#[test]
fn sidebar_doc_dialogs_target_a_document_outside_the_active_pane() {
    let app = TestShell::new();
    let (id, route) = app.shell(|view, _, _| {
        let route = view.state.split.active().active_route();
        let doc = view
            .state
            .store
            .favorite_docs()
            .into_iter()
            .find(|doc| route.doc_id() != Some(doc.id.as_str()))
            .expect("favorite outside the active pane");
        (doc.id.clone(), route.clone())
    });
    let row = format!("desktop.sidebar.fav.{id}");
    let has =
        |id: &str| app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id));

    app.right_click(&row);
    app.click("desktop.sidebar.tree_menu.view_info");
    assert!(has("desktop.header.dialog"));
    assert!(has("desktop.header.info.tag.add"));
    app.key("escape");
    assert!(!has("desktop.header.dialog"));

    for action in ["Cancel", "Escape", "Backdrop", "Confirm"] {
        app.right_click(&row);
        app.click(TRASH);
        assert!(has("desktop.header.dialog"));
        let trashed = || {
            app.shell(|view, _, _| {
                view.state
                    .store
                    .get_doc(&id)
                    .expect("document")
                    .meta
                    .trashed
            })
        };
        assert!(!trashed());
        match action {
            "Cancel" => app.click("desktop.header.trash.cancel"),
            "Escape" => app.key("escape"),
            "Backdrop" => {
                app.window.simulate_click(point(px(40.0), px(96.0)));
                app.frame();
            }
            "Confirm" => app.click("desktop.header.trash.confirm"),
            _ => unreachable!(),
        }
        assert!(!has("desktop.header.dialog"));
        assert_eq!(trashed(), action == "Confirm");
        app.shell(|view, _, _| assert_eq!(view.state.split.active().active_route(), &route));
    }
    assert!(
        app.reopen()
            .store
            .get_doc(&id)
            .expect("saved document")
            .meta
            .trashed
    );
}

#[test]
fn sidebar_doc_menu_split_follows_viewport_width() {
    for (width, split) in [(320, false), (390, false), (639, false), (640, true)] {
        let app = TestShell::at_width(width, false);
        if !app.shell(|view, _, _| view.state.sidebar.open) {
            app.click("desktop.topbar.sidebar_toggle");
        }
        let id = app.shell(|view, _, _| view.state().store.favorite_docs()[0].id.clone());
        app.right_click(&format!("desktop.sidebar.fav.{id}"));
        app.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            assert!(frame.elements.contains_key(OPEN_TAB));
            assert_eq!(frame.elements.contains_key(OPEN_SPLIT), split);
            let menu = frame.elements["desktop.sidebar.tree_menu"].bounds;
            assert!(menu.x >= 0.0 && menu.x + menu.width <= width as f32);
        });
    }
}

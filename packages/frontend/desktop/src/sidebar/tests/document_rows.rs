use super::*;

#[test]
fn favorite_folder_documents_expand_linked_rows_independently() {
    use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

    let app = TestShell::new();
    app.shell(|view, _, cx| {
        for id in ["f-desktop", "f-eng"] {
            assert!(
                view.state
                    .store
                    .toggle_favorite_target(&FavoriteRef::new(FavoriteKind::Folder, id))
            );
        }
        view.state.sidebar.set_show_linked_doc_in_sidebar(true);
        cx.notify();
    });
    app.frame();

    let parent = "desktop.sidebar.fav_folder.f-eng";
    let nested = "desktop.sidebar.fav_folder.f-eng.f-desktop";
    let top = "desktop.sidebar.fav_folder.f-desktop";
    let next = "desktop.sidebar.fav.doc-arch";
    let bounds = |id: &str| app.shell(|_, window, _| window.frame_snapshot().elements[id].bounds);
    let click_doc_arrow = |folder: &str, depth: f32| {
        let row = bounds(folder);
        app.window.simulate_click(point(
            px(row.x + 16.0 + depth * 20.0),
            px(row.y + 32.0 + row.height / 2.0),
        ));
        app.frame();
    };

    app.click(parent);
    app.click(nested);
    click_doc_arrow(nested, 2.0);
    app.click(top);
    assert_eq!(bounds(next).y - bounds(top).y, 96.0);

    let assert_linked_rows = |nested_open: bool, top_open: bool| {
        app.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            for (folder_path, expanded) in
                [("f-eng/f-desktop", nested_open), ("f-desktop", top_open)]
            {
                let path = format!("fav-fdoc/{folder_path}:link-arch-1/doc-arch");
                assert!(
                    frame
                        .elements
                        .contains_key(&format!("desktop.sidebar.fav_doc.{path}"))
                );
                for doc in ["doc-sync", "doc-board"] {
                    let id = format!("desktop.sidebar.linked_doc.{path}/{doc}");
                    assert_eq!(frame.elements.contains_key(&id), expanded, "{id}");
                }
            }
        });
    };
    assert_linked_rows(true, false);
    for (folder, depth, nested_open, top_open) in [
        (top, 1.0, true, true),
        (nested, 2.0, false, true),
        (nested, 2.0, true, true),
        (top, 1.0, true, false),
    ] {
        click_doc_arrow(folder, depth);
        assert_linked_rows(nested_open, top_open);
    }
}

#[test]
fn custom_doc_icon_renders_in_sidebar_tab_and_all_docs() {
    use crate::{DesktopRoute, doc_store::ExplorerIconData};

    let app = TestShell::new();
    let doc_id = app.shell(|view, _, cx| {
        let id = view.state().store.favorite_docs()[0].id.clone();
        assert!(
            view.state
                .store
                .set_doc_icon(&id, Some(&ExplorerIconData::emoji("🚀")))
        );
        view.state
            .navigate_active_pane(DesktopRoute::Doc(id.clone()));
        cx.notify();
        id
    });
    app.frame();
    app.shell(|view, window, _| {
        let snap = window.frame_snapshot();
        assert!(
            snap.elements
                .contains_key(&format!("desktop.sidebar.fav.{doc_id}"))
        );
        assert!(snap.elements.contains_key("desktop.app_tabs.tab.0"));
        assert_eq!(
            view.state().store.doc_icon(&doc_id),
            Some(ExplorerIconData::emoji("🚀"))
        );
    });

    app.shell(|view, _, cx| {
        view.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    app.frame();
    app.shell(|view, window, _| {
        let snap = window.frame_snapshot();
        assert!(
            snap.elements
                .contains_key(&format!("desktop.list.doc.{doc_id}"))
        );
        assert_eq!(
            view.state().store.doc_icon(&doc_id),
            Some(ExplorerIconData::emoji("🚀"))
        );
    });
}

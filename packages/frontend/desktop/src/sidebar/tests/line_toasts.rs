//! The line toasts of the sidebar tree menu, after the `0.27.5` navigation panel.

use affine_i18n::Key;
use ui::{point, px};

use super::{FAVORITE, Popup, TRASH, TestShell, TreeMenu, TreeTarget};
use crate::split_view::DesktopRoute;

/// The texts of the mounted line toasts, oldest first.
fn toasts(app: &TestShell) -> Vec<String> {
    app.shell(|view, _, cx| {
        let now = crate::motion::now_ms(cx);
        view.notifications
            .line_toasts
            .views(now)
            .into_iter()
            .map(|toast| toast.message.to_string())
            .collect()
    })
}

fn open_menu(app: &TestShell, target: TreeTarget) {
    app.shell(|view, _, cx| {
        view.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
            target,
            point(px(120.0), px(120.0)),
            &view.state,
        )));
        cx.notify();
    });
    app.frame();
}

fn rename(app: &TestShell, target: TreeTarget, name: &str) {
    open_menu(app, target);
    app.click("desktop.sidebar.tree_menu.rename");
    app.input(|handler| handler.replace_text_in_range(None, name));
    app.key("enter");
}

#[test]
fn sidebar_tree_menu_toasts_a_collection_rename_a_tag_delete_and_a_document_trash_only() {
    let collection = || TreeTarget::Group {
        route: DesktopRoute::Collection("col-rust-core".into()),
        in_favorites: false,
    };
    let tag = || TreeTarget::Group {
        route: DesktopRoute::Tag("rust".into()),
        in_favorites: false,
    };
    let current_name = |app: &TestShell| {
        app.shell(|view, _, _| {
            view.state
                .store
                .collection_record("col-rust-core")
                .expect("collection")
                .name
        })
    };
    let renamed = Key::ShellToastRenamed.t(ui_i18n::Locale::En);
    let tag_deleted = Key::ShellToastTagDeleted.t(ui_i18n::Locale::En);
    let trashed = Key::ShellToastMovedToTrash.t(ui_i18n::Locale::En);
    let cases: [(&str, &dyn Fn(&TestShell), &[&str]); 7] = [
        (
            "collection rename",
            &|app| rename(app, collection(), "Renamed core"),
            &[renamed],
        ),
        (
            "collection rename to the same name",
            &|app| rename(app, collection(), &current_name(app)),
            &[],
        ),
        ("tag rename", &|app| rename(app, tag(), "Rusty"), &[]),
        (
            "tag delete",
            &|app| {
                open_menu(app, tag());
                app.click("desktop.sidebar.tree_menu.delete");
            },
            &[tag_deleted],
        ),
        (
            "collection delete",
            &|app| {
                open_menu(app, collection());
                app.click("desktop.sidebar.tree_menu.delete");
            },
            &[],
        ),
        (
            "document trash",
            &|app| {
                app.right_click("desktop.sidebar.fav.doc-arch");
                app.click(TRASH);
                app.click("desktop.header.trash.confirm");
            },
            &[trashed],
        ),
        (
            "document favorite",
            &|app| {
                app.right_click("desktop.sidebar.fav.doc-arch");
                app.click(FAVORITE);
            },
            &[],
        ),
    ];
    for (name, act, expected) in cases {
        let app = TestShell::new();
        act(&app);
        assert_eq!(toasts(&app), expected, "{name}");
    }
}

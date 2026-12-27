//! The line toasts of the document header, Quick Search, and the trash, after `0.27.5`.

use affine_i18n::Key;
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::Shell;
use crate::{
    DesktopAppState, DesktopRoute, QuickCommandId, quick_search::DocCommand,
    split_view::DocViewMode,
};

const TRASHED: &str = "doc-legacy-draft";

fn toasts(app: &Shell) -> Vec<String> {
    app.update(|shell, _, cx| {
        let now = crate::motion::now_ms(cx);
        shell
            .notifications
            .line_toasts
            .views(now)
            .into_iter()
            .map(|toast| toast.message.to_string())
            .collect()
    })
}

fn page_shell() -> Shell {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane("doc-arch");
    Shell::with_state(1280, state)
}

fn trash_shell(extra_trashed: Option<&str>) -> Shell {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    if let Some(doc) = extra_trashed {
        assert!(state.trash_doc(doc));
    }
    state.navigate_active_pane(DesktopRoute::Trash);
    Shell::with_state(1280, state)
}

#[test]
fn header_favorite_and_trash_toast_as_in_the_page_header_and_quick_search_shows_none_for_trash() {
    let t = |key: Key| key.t(Locale::En).to_owned();
    let favorite = |app: &Shell| {
        app.update(|shell, _, _| {
            shell
                .state
                .store
                .get_doc("doc-arch")
                .unwrap()
                .meta
                .is_favorite
        })
    };
    let cases: [(&str, &dyn Fn(&Shell), Vec<String>); 4] = [
        (
            "header star",
            &|app| app.click("desktop.topbar.favorite"),
            vec![t(Key::ShellToastRemovedFromFavorites)],
        ),
        (
            "header menu favorite",
            &|app| {
                app.click("desktop.topbar.more");
                app.click("desktop.header.menu.favorite");
            },
            vec![t(Key::ShellToastRemovedFromFavorites)],
        ),
        (
            "header menu trash",
            &|app| {
                app.click("desktop.topbar.more");
                app.click("desktop.header.menu.trash");
                app.click("desktop.header.trash.confirm");
            },
            vec![],
        ),
        (
            "quick search trash",
            &|app| {
                app.update(|shell, window, cx| {
                    shell.open_search(window, cx);
                    shell.run_search_command(
                        QuickCommandId::Doc(DocCommand::MoveToTrash, DocViewMode::Page),
                        window,
                        cx,
                    );
                });
                app.window.request_frame();
                app.click("desktop.header.trash.confirm");
            },
            vec![],
        ),
    ];
    for (name, act, expected) in cases {
        let app = page_shell();
        assert!(favorite(&app), "{name}");
        act(&app);
        assert_eq!(toasts(&app), expected, "{name}");
    }
    // The star adds the favorite again with the other text, and the new toast replaces the
    // one before it.
    let app = page_shell();
    app.click("desktop.topbar.favorite");
    app.click("desktop.topbar.favorite");
    assert!(favorite(&app));
    assert_eq!(toasts(&app), [t(Key::ShellToastAddedToFavorites)]);
}

#[test]
fn trash_restore_and_permanent_delete_toast_once_with_the_title_or_the_document_count() {
    let title = trash_shell(None).update(|shell, _, _| {
        shell
            .state
            .store
            .get_doc(TRASHED)
            .unwrap()
            .meta
            .title
            .clone()
    });
    let restored = affine_i18n::shell_toast_restored(Locale::En, &title);
    let deleted = Key::ShellToastPermanentlyDeleted.t(Locale::En).to_owned();
    let restore_row = format!("desktop.trash.restore.{TRASHED}");
    let delete_row = format!("desktop.trash.delete.{TRASHED}");
    let open_row = format!("desktop.trash.open.{TRASHED}");
    // A click on the check box of a row starts select mode, which shows `Select all`.
    let select_row = format!("desktop.trash.select.{TRASHED}");
    // (case, also trash `doc-sync`, clicks, toasts)
    let cases: [(&str, bool, Vec<&str>, Vec<String>); 7] = [
        (
            "row restore",
            false,
            vec![&restore_row],
            vec![restored.clone()],
        ),
        (
            "footer restore",
            false,
            vec![&open_row, "desktop.trash.footer.restore"],
            vec![restored.clone()],
        ),
        (
            "row delete",
            false,
            vec![&delete_row, "desktop.trash.confirm.delete"],
            vec![deleted.clone()],
        ),
        (
            "footer delete",
            false,
            vec![
                &open_row,
                "desktop.trash.footer.delete",
                "desktop.trash.confirm.delete",
            ],
            vec![deleted.clone()],
        ),
        (
            "one selected restore",
            false,
            vec![&select_row, "desktop.trash.restore_selected"],
            vec![Key::ShellToastDocRestored.t(Locale::En).to_owned()],
        ),
        (
            "two selected restore",
            true,
            vec![
                &select_row,
                "desktop.trash.select_all",
                "desktop.trash.restore_selected",
            ],
            vec![Key::ShellToastDocsRestored.t(Locale::En).to_owned()],
        ),
        (
            "selected delete",
            true,
            vec![
                &select_row,
                "desktop.trash.select_all",
                "desktop.trash.delete_selected",
                "desktop.trash.confirm.delete",
            ],
            vec![deleted.clone()],
        ),
    ];
    for (name, two, clicks, expected) in cases {
        let app = trash_shell(two.then_some("doc-sync"));
        for id in clicks {
            app.click(id);
        }
        assert_eq!(toasts(&app), expected, "{name}");
    }
    // A cancelled delete shows nothing.
    let app = trash_shell(None);
    app.click(&delete_row);
    app.key("escape");
    assert!(toasts(&app).is_empty());
}

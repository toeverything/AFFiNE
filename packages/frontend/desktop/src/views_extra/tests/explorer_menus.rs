use std::path::PathBuf;

use affine_store::directory::DocMode;
use ui::{Modifiers, MouseButton};
use ui_tokens::ThemeMode;

use super::{DesktopAppState, DesktopRoute, Shell};
use crate::sqlite_loader::SqliteLazyBacking;

const ROW_TIME: i64 = 1_900_000_000_000;

fn explorer(readonly: bool, route: DesktopRoute) -> (Shell, Vec<String>) {
    explorer_at(1280, readonly, route)
}

fn explorer_at(width: u32, readonly: bool, route: DesktopRoute) -> (Shell, Vec<String>) {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.web_chrome = true;
    let docs = (0..5)
        .map(|i| {
            state
                .store
                .create_doc(format!("Row {i}"), DocMode::Page, None, ROW_TIME + i)
        })
        .collect();
    if readonly {
        state.store.sqlite_backing = Some(SqliteLazyBacking::new(
            PathBuf::from("readonly.affine"),
            "ws-ro",
            0,
        ));
    }
    state.navigate_active_pane(route);
    (Shell::with_state(width, state), docs)
}

impl Shell {
    fn tabs(&self) -> usize {
        self.update(|shell, _, _| shell.state.split.panes[0].tabs.len())
    }

    fn text(&self, id: &str) -> Option<String> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id)?.text.clone())
    }

    fn interactive(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements[id].interactive)
    }

    fn doc<R>(&self, id: &str, read: impl FnOnce(&crate::doc_store::DesktopDocMeta) -> R) -> R {
        self.update(|shell, _, _| read(&shell.state.store.get_doc(id).unwrap().meta))
    }

    fn doc_count(&self) -> usize {
        self.update(|shell, _, _| shell.state.store.docs.len())
    }
}

#[test]
fn explorer_row_clicks_open_in_place_a_background_tab_a_split_view_select_or_the_row_menu() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Outcome {
        InPlace,
        NewTab,
        Split,
        Select,
        Menu,
    }
    let platform = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    let platform_alt = Modifiers {
        alt: true,
        ..platform
    };
    let control_alt = Modifiers {
        alt: true,
        ..control
    };
    // (width, button, modifiers, outcome)
    let cases = [
        (
            1280,
            MouseButton::Left,
            Modifiers::default(),
            Outcome::InPlace,
        ),
        (1280, MouseButton::Left, platform, Outcome::NewTab),
        (1280, MouseButton::Left, control, Outcome::NewTab),
        (
            1280,
            MouseButton::Middle,
            Modifiers::default(),
            Outcome::NewTab,
        ),
        (1280, MouseButton::Left, platform_alt, Outcome::Split),
        (1280, MouseButton::Left, control_alt, Outcome::Split),
        (639, MouseButton::Left, platform_alt, Outcome::InPlace),
        (1280, MouseButton::Left, shift, Outcome::Select),
        (
            1280,
            MouseButton::Right,
            Modifiers::default(),
            Outcome::Menu,
        ),
    ];
    for (width, button, modifiers, outcome) in cases {
        let case = format!("{width} {button:?} {modifiers:?}");
        let (app, docs) = explorer_at(width, false, DesktopRoute::AllDocs);
        let tabs = app.tabs();
        app.press(&format!("desktop.list.doc.{}", docs[0]), button, modifiers);
        let (panes, active_pane) = app
            .update(|shell, _, _| (shell.state.split.panes.len(), shell.state.split.active_pane));
        let opened = DesktopRoute::Doc(docs[0].clone());
        let (tabs_after, route, split) = match outcome {
            Outcome::InPlace => (tabs, opened, false),
            Outcome::NewTab => (tabs + 1, DesktopRoute::AllDocs, false),
            Outcome::Split => (tabs, opened, true),
            Outcome::Select | Outcome::Menu => (tabs, DesktopRoute::AllDocs, false),
        };
        assert_eq!(app.tabs(), tabs_after, "{case}");
        assert_eq!(app.route(), route, "{case}");
        assert_eq!(
            (panes, active_pane),
            if split { (2, 1) } else { (1, 0) },
            "{case}"
        );
        if outcome == Outcome::NewTab {
            let tab = app.update(|shell, _, _| shell.state.split.panes[0].tabs[tabs].route.clone());
            assert_eq!(tab, DesktopRoute::Doc(docs[0].clone()), "{case}");
        }
        assert_eq!(
            app.contains("desktop.explorer.selected"),
            outcome == Outcome::Select,
            "{case}"
        );
        assert_eq!(
            app.contains("desktop.explorer.menu"),
            outcome == Outcome::Menu,
            "{case}"
        );
        if outcome == Outcome::Menu {
            for item in ["favorite", "info", "new_tab", "split", "duplicate", "trash"] {
                let id = format!("desktop.explorer.menu.{item}");
                assert!(app.interactive(&id), "{case}: {id}");
            }
        }
    }
}

#[test]
fn explorer_favorite_star_and_row_menu_toggle_the_favorite() {
    let (app, docs) = explorer(false, DesktopRoute::AllDocs);
    let row = format!("desktop.list.doc.{}", docs[0]);
    let star = format!("desktop.explorer.favorite.{}", docs[0]);
    app.hover(&row);
    app.click(&star);
    assert!(app.doc(&docs[0], |doc| doc.is_favorite));
    assert_eq!(app.route(), DesktopRoute::AllDocs);

    app.right_click(&row);
    assert_eq!(
        app.text("desktop.explorer.menu.favorite").as_deref(),
        Some("Remove from favourites")
    );
    app.click("desktop.explorer.menu.favorite");
    assert!(!app.doc(&docs[0], |doc| doc.is_favorite));
    assert!(!app.contains("desktop.explorer.menu"));
    app.right_click(&row);
    assert_eq!(
        app.text("desktop.explorer.menu.favorite").as_deref(),
        Some("Add to favourites")
    );
}

#[test]
fn explorer_duplicate_and_move_to_trash_wait_for_the_row_menu_and_confirmation() {
    let (app, docs) = explorer(false, DesktopRoute::AllDocs);
    let row = format!("desktop.list.doc.{}", docs[0]);
    let count = app.doc_count();
    app.right_click(&row);
    app.click("desktop.explorer.menu.duplicate");
    assert_eq!(app.doc_count(), count + 1);
    assert_eq!(app.route(), DesktopRoute::AllDocs);
    app.update(|shell, _, _| {
        assert!(
            shell
                .state
                .store
                .docs
                .values()
                .any(|entry| entry.meta.title == "Row 0(1)")
        );
    });

    let before = app.root_update();
    app.right_click(&row);
    app.click("desktop.explorer.menu.trash");
    assert!(!app.contains("desktop.explorer.menu"));
    assert_eq!(
        app.text("desktop.trash_prompt.body").as_deref(),
        Some("Row 0 will be moved to trash")
    );
    app.key("escape");
    assert!(!app.contains("desktop.trash_prompt"));
    assert_eq!(app.root_update(), before);
    assert!(!app.doc(&docs[0], |doc| doc.trashed));

    app.right_click(&row);
    app.click("desktop.explorer.menu.trash");
    app.click("desktop.trash_prompt.cancel");
    assert!(!app.doc(&docs[0], |doc| doc.trashed));
    app.right_click(&row);
    app.click("desktop.explorer.menu.trash");
    app.click("desktop.trash_prompt.confirm");
    assert!(app.doc(&docs[0], |doc| doc.trashed));
    assert!(!app.contains("desktop.trash_prompt"));

    app.press(
        &format!("desktop.list.doc.{}", docs[1]),
        MouseButton::Left,
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    app.click(&format!("desktop.list.doc.{}", docs[2]));
    app.click("desktop.explorer.trash");
    assert_eq!(
        app.text("desktop.trash_prompt.body").as_deref(),
        Some("2 docs will be moved to Trash")
    );
    app.key("escape");
    assert!(!app.doc(&docs[1], |doc| doc.trashed));
    app.click("desktop.explorer.trash");
    app.click("desktop.trash_prompt.confirm");
    assert!(app.doc(&docs[1], |doc| doc.trashed) && app.doc(&docs[2], |doc| doc.trashed));
    assert!(!app.contains("desktop.explorer.selected"));
}

#[test]
fn explorer_shift_click_selects_ranges_and_escape_leaves_selection() {
    // Newest first: rows show docs[4], docs[3], docs[2], docs[1], docs[0].
    let (app, docs) = explorer(false, DesktopRoute::AllDocs);
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    let row = |index: usize| format!("desktop.list.doc.{}", docs[index]);
    let selected = |app: &Shell| -> Vec<usize> {
        (0..docs.len())
            .filter(|&index| app.contains(&format!("desktop.explorer.selected.{}", docs[index])))
            .collect()
    };
    // (row, shift, selected rows after the click)
    let steps: [(usize, bool, &[usize]); 4] = [
        (3, true, &[3]),
        (1, true, &[1, 2, 3]),
        (2, false, &[1, 3]),
        (4, true, &[1, 4]),
    ];
    for (index, with_shift, expected) in steps {
        let modifiers = if with_shift {
            shift
        } else {
            Modifiers::default()
        };
        app.press(&row(index), MouseButton::Left, modifiers);
        assert_eq!(selected(&app), expected, "row {index}");
        assert_eq!(app.route(), DesktopRoute::AllDocs);
    }
    assert_eq!(
        app.text("desktop.explorer.selected").as_deref(),
        Some("2 selected")
    );
    app.key("escape");
    assert!(!app.contains("desktop.explorer.selected"));
    assert!(selected(&app).is_empty());

    let (readonly, docs) = explorer(true, DesktopRoute::AllDocs);
    readonly.press(
        &format!("desktop.list.doc.{}", docs[0]),
        MouseButton::Left,
        shift,
    );
    assert!(!readonly.contains("desktop.explorer.selected"));
    assert_eq!(readonly.route(), DesktopRoute::Doc(docs[0].clone()));
}

#[test]
fn tag_breadcrumb_switches_tags_and_returns_to_the_tag_overview() {
    let (app, _) = explorer(false, DesktopRoute::Tag("architecture".into()));
    assert!(!app.contains("desktop.explorer.new_doc"));
    let label = app.update(|shell, _, _| shell.state.store.tag_label("architecture"));
    assert_eq!(app.text("desktop.explorer.breadcrumb.tag"), Some(label));
    app.click("desktop.explorer.breadcrumb.tag");
    assert!(app.contains("desktop.explorer.tag_switch.architecture"));
    app.click("desktop.explorer.tag_switch.design");
    assert_eq!(app.route(), DesktopRoute::Tag("design".into()));
    assert!(app.contains("desktop.list.doc.doc-board"));

    app.click("desktop.explorer.breadcrumb.tags");
    assert_eq!(app.route(), DesktopRoute::AllDocs);
    assert!(app.contains("desktop.explorer.group.0"));
    assert!(!app.contains("desktop.explorer.breadcrumb.tag"));
}

#[test]
fn all_docs_new_doc_button_creates_the_default_or_chosen_mode_only_when_writable() {
    for readonly in [false, true] {
        let (app, _) = explorer(readonly, DesktopRoute::AllDocs);
        let count = app.doc_count();
        assert_eq!(app.interactive("desktop.explorer.new_doc"), !readonly);
        assert_eq!(app.interactive("desktop.explorer.new_doc.menu"), !readonly);
        if readonly {
            continue;
        }
        app.click("desktop.explorer.new_doc");
        let DesktopRoute::Doc(page) = app.route() else {
            panic!("New doc must open the new document");
        };
        assert_eq!(app.doc_count(), count + 1);
        app.doc(&page, |doc| assert_eq!(doc.default_mode, DocMode::Page));

        app.update(|shell, _, cx| {
            shell.state.navigate_active_pane(DesktopRoute::AllDocs);
            cx.notify();
        });
        app.window.request_frame();
        app.click("desktop.explorer.new_doc.menu");
        app.click("desktop.explorer.menu.new_edgeless");
        let DesktopRoute::Doc(board) = app.route() else {
            panic!("Edgeless must open the new document");
        };
        assert_eq!(app.doc_count(), count + 2);
        app.doc(&board, |doc| {
            assert_eq!(doc.default_mode, DocMode::Edgeless)
        });
    }
}

#[test]
fn new_doc_menu_cards_follow_the_route_and_turn_off_in_a_read_only_workspace() {
    let collection = DesktopRoute::Collection("col-rust-core".into());
    // (route, the cards of `CreateNewPagePopup`)
    for (route, cards) in [
        (
            DesktopRoute::AllDocs,
            &[
                ("new_page", "New page"),
                ("new_edgeless", "New edgeless"),
                ("import", "Import"),
            ][..],
        ),
        (
            collection,
            &[("new_page", "New page"), ("new_edgeless", "New edgeless")][..],
        ),
    ] {
        let (app, _) = explorer(false, route.clone());
        app.click("desktop.explorer.new_doc.menu");
        for (id, title) in cards {
            let id = format!("desktop.explorer.menu.{id}");
            assert_eq!(app.text(&id).as_deref(), Some(*title), "{route:?} {id}");
            assert!(app.interactive(&id), "{route:?} {id}");
        }
        assert_eq!(
            app.contains("desktop.explorer.menu.import"),
            cards.len() == 3,
            "{route:?}"
        );

        // The workspace turns read-only while the menu is open.
        app.update(|shell, _, cx| {
            shell.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
                PathBuf::from("readonly.affine"),
                "ws-ro",
                0,
            ));
            cx.notify();
        });
        app.window.request_frame();
        let count = app.doc_count();
        // A read-only workspace closes the menu or leaves its cards without a handler.
        for (id, _) in cards {
            let id = format!("desktop.explorer.menu.{id}");
            if app.contains(&id) {
                assert!(!app.interactive(&id), "{route:?} {id}");
                app.click(&id);
            }
        }
        assert_eq!(app.doc_count(), count, "{route:?}");
        assert!(!app.contains("desktop.header.import"), "{route:?}");
    }
}

#[test]
fn import_card_opens_the_import_dialog_that_a_read_only_workspace_refuses() {
    let (app, _) = explorer(false, DesktopRoute::AllDocs);
    app.click("desktop.explorer.new_doc.menu");
    app.click("desktop.explorer.menu.import");
    assert!(!app.contains("desktop.explorer.menu"));
    assert!(app.contains("desktop.header.import"));

    let (app, _) = explorer(true, DesktopRoute::AllDocs);
    app.update(|shell, window, cx| shell.show_doc_import(window, cx));
    app.window.request_frame();
    assert!(!app.contains("desktop.header.import"));
}

#[test]
fn explorer_escape_closes_the_menu_or_prompt_before_it_ends_the_selection() {
    let (app, docs) = explorer(false, DesktopRoute::AllDocs);
    app.press(
        &format!("desktop.list.doc.{}", docs[0]),
        MouseButton::Left,
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    app.click(&format!("desktop.list.doc.{}", docs[1]));
    let open_row_menu = |app: &Shell| app.right_click(&format!("desktop.list.doc.{}", docs[2]));
    let open_prompt = |app: &Shell| app.click("desktop.explorer.trash");
    // (what opens over the selection, the element that the first Escape closes)
    let layers: [(&dyn Fn(&Shell), &str); 2] = [
        (&open_row_menu, "desktop.explorer.menu"),
        (&open_prompt, "desktop.trash_prompt"),
    ];
    for (open, closes) in layers {
        open(&app);
        assert!(app.contains(closes), "{closes}");
        app.key("escape");
        assert!(!app.contains(closes), "{closes}");
        assert_eq!(
            app.text("desktop.explorer.selected").as_deref(),
            Some("2 selected"),
            "{closes}"
        );
    }
    app.key("escape");
    assert!(!app.contains("desktop.explorer.selected"));
    assert!(!app.doc(&docs[0], |doc| doc.trashed));
}

#[test]
fn explorer_row_ignores_the_back_and_forward_mouse_buttons() {
    for direction in [
        ui::NavigationDirection::Back,
        ui::NavigationDirection::Forward,
    ] {
        let (app, docs) = explorer(false, DesktopRoute::AllDocs);
        let tabs = app.tabs();
        let row = format!("desktop.list.doc.{}", docs[0]);
        app.press(&row, MouseButton::Navigate(direction), Modifiers::default());
        assert!(!app.contains("desktop.explorer.menu"), "{direction:?}");
        assert_eq!(app.tabs(), tabs, "{direction:?}");
        assert_ne!(
            app.route(),
            DesktopRoute::Doc(docs[0].clone()),
            "{direction:?}"
        );
    }
}

#[test]
fn tag_switcher_search_filters_tags_and_reports_no_match() {
    let (app, _) = explorer(false, DesktopRoute::Tag("architecture".into()));
    app.click("desktop.explorer.breadcrumb.tag");
    assert!(app.contains("desktop.explorer.tag_search"));
    // (query, tags shown, tags hidden)
    let cases: [(&str, &[&str], &[&str]); 3] = [
        ("", &["architecture", "design", "rust"], &[]),
        ("DES", &["design"], &["architecture", "rust"]),
        ("zzz", &[], &["architecture", "design", "rust"]),
    ];
    let mut previous = String::new();
    for (query, shown, hidden) in cases {
        let len = previous.encode_utf16().count();
        app.input(|input| input.replace_text_in_range(Some(0..len), query));
        previous = query.to_owned();
        for tag in shown {
            assert!(
                app.contains(&format!("desktop.explorer.tag_switch.{tag}")),
                "{query}: {tag}"
            );
        }
        for tag in hidden {
            assert!(
                !app.contains(&format!("desktop.explorer.tag_switch.{tag}")),
                "{query}: {tag}"
            );
        }
        assert_eq!(
            app.text("desktop.explorer.tag_switch.empty").as_deref(),
            shown.is_empty().then_some("Found 0 results"),
            "{query}"
        );
    }
}

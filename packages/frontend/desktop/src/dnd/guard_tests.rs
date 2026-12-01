//! App tab, window focus, modal dialog, and resize guards of the drag session.

use ui::{Pixels, PlatformWindow as _, Point, point, px, size};

use super::tests::{Ui, list, row};
use crate::{sidebar::SidebarSection, split_view::DesktopRoute};

impl Ui {
    /// Open a second app tab that shows `doc` and return the center of the tab.
    fn open_doc_tab(&self, doc: &str) -> Point<Pixels> {
        self.shell(|shell, _, cx| {
            shell
                .state
                .open_app_tab(crate::split_view::DocViewMode::Page);
            shell
                .state
                .navigate_active_pane(DesktopRoute::Doc(doc.into()));
            cx.notify();
        });
        self.frame();
        self.bounds("desktop.app_tabs.tab.1").center()
    }

    fn tags(&self, doc: &str) -> Vec<String> {
        self.shell(|shell, _, _| {
            shell
                .state
                .store
                .get_doc(doc)
                .expect("doc")
                .meta
                .tags
                .clone()
        })
    }

    fn tab_ids(&self) -> Vec<u64> {
        self.shell(|shell, _, _| {
            shell.state.split.panes[0]
                .tabs
                .iter()
                .map(|t| t.id)
                .collect()
        })
    }
}

#[test]
fn app_tab_drag_drops_the_document_of_the_press_or_nothing() {
    for change_route in [false, true] {
        let ui = Ui::new();
        let tab = ui.open_doc_tab("doc-board");
        let tag = ui.bounds(&row("tag", "journal")).center();
        ui.down(tab);
        if change_route {
            // Before the first move the tab shows another document.
            ui.shell(|shell, _, cx| {
                let route = DesktopRoute::Doc("doc-sync".into());
                shell.state.navigate_active_pane(route);
                cx.notify();
            });
            ui.frame();
        }
        ui.mv(point(tab.x, tag.y));
        ui.mv(tag);
        ui.up(tag);
        let journal = |doc: &str| ui.tags(doc).iter().any(|tag| tag == "journal");
        assert_eq!(journal("doc-board"), !change_route, "{change_route}");
        assert!(!journal("doc-sync"), "{change_route}");
        assert_eq!(ui.writes(), u64::from(!change_route));
        let reopened = ui.reopen();
        let tagged = |doc: &str| {
            let meta = &reopened.store.get_doc(doc).expect("doc").meta;
            meta.tags.iter().any(|tag| tag == "journal")
        };
        assert_eq!(tagged("doc-board"), !change_route);
        assert!(!tagged("doc-sync"));
    }
}

#[test]
fn read_only_and_trashed_document_tabs_still_reorder_in_the_strip() {
    for read_only in [true, false] {
        let ui = Ui::new();
        ui.open_doc_tab("doc-board");
        ui.shell(|shell, _, cx| {
            if read_only {
                shell.state.store.sqlite_backing =
                    Some(crate::sqlite_loader::SqliteLazyBacking::new(
                        std::path::PathBuf::from("readonly.affine"),
                        "ws-ro",
                        0,
                    ));
            } else {
                assert!(shell.state.trash_doc("doc-board"));
            }
            cx.notify();
        });
        ui.frame();
        let before = ui.tab_ids();
        let from = ui.bounds("desktop.app_tabs.tab.1").center();
        let to = ui.bounds("desktop.app_tabs.tab.0");
        ui.down(from);
        ui.mv(point(to.left() + px(8.0), from.y));
        assert!(ui.has("desktop.app_tabs.drop_indicator"), "{read_only}");
        ui.up(point(to.left() + px(8.0), from.y));
        assert_eq!(ui.tab_ids(), [before[1], before[0]], "{read_only}");
        ui.shell(|shell, _, _| assert!(shell.dnd.session.is_none()));
    }
}

#[test]
fn a_lost_window_focus_cancels_list_and_tab_drags_for_good() {
    for (tab_source, reactivate) in [(false, false), (false, true), (true, false), (true, true)] {
        let ui = Ui::new();
        let tag = ui.bounds(&row("tag", "journal")).center();
        if tab_source {
            let tab = ui.open_doc_tab("doc-board");
            ui.down(tab);
            ui.mv(point(tab.x, tag.y));
            ui.mv(tag);
        } else {
            ui.hover_drag(&list("doc-board"), tag);
        }
        ui.shell(|shell, _, _| {
            assert!(
                shell
                    .dnd
                    .session
                    .as_ref()
                    .is_some_and(|s| s.target.is_some())
            );
        });
        // The frame that a focus change draws checks the drag with the window inactive.
        ui.shell(|shell, _, cx| shell.refresh_drag_target(false, cx));
        if reactivate {
            ui.frame();
            ui.mv(tag);
        }
        ui.up(tag);
        let case = (tab_source, reactivate);
        assert_eq!(ui.writes(), 0, "{case:?}");
        assert!(
            !ui.tags("doc-board").iter().any(|t| t == "journal"),
            "{case:?}"
        );
        ui.shell(|shell, _, _| assert!(shell.dnd.session.is_none(), "{case:?}"));
    }
}

#[test]
fn a_modal_dialog_during_a_drag_cancels_it_without_a_write() {
    let ui = Ui::new();
    let tag = ui.bounds(&row("tag", "design")).center();
    ui.hover_drag(&list("doc-sync"), tag);
    ui.shell(|shell, window, cx| {
        assert!(shell.confirm_drag_to_trash("doc-board", window, cx));
    });
    ui.frame();
    assert!(ui.has("desktop.header.trash.confirm"));
    ui.up(tag);
    assert_eq!(ui.writes(), 0);
    assert!(!ui.tags("doc-sync").iter().any(|t| t == "design"));
    let reopened = ui.reopen();
    let meta = &reopened.store.get_doc("doc-sync").expect("doc").meta;
    assert!(!meta.tags.iter().any(|t| t == "design"));
    assert!(
        !reopened
            .store
            .get_doc("doc-board")
            .expect("doc")
            .meta
            .trashed
    );
}

#[test]
fn app_tab_hover_ends_when_the_row_moves_away_under_a_still_pointer() {
    let ui = Ui::new();
    let folder = ui.shell(|shell, _, cx| {
        let store = &mut shell.state.store;
        let folder = store.create_folder("Alpha", None);
        store.move_doc_to_folder("doc-sync", Some(&folder));
        shell.state.sidebar.expanded_folders.clear();
        cx.notify();
        folder
    });
    let tab = ui.open_doc_tab("doc-board");
    let open = || ui.shell(|shell, _, _| shell.state.sidebar.expanded_folders.contains(&folder));
    for move_away in [false, true] {
        let target = ui.bounds(&row("folder", &folder)).center();
        ui.down(tab);
        ui.mv(point(tab.x, target.y));
        ui.mv(target);
        ui.advance(999);
        if move_away {
            ui.shell(|shell, _, cx| {
                shell
                    .state
                    .sidebar
                    .toggle_section(SidebarSection::Favorites);
                cx.notify();
            });
            ui.frame();
        }
        ui.advance(1);
        assert_eq!(open(), !move_away, "{move_away}");
        ui.key("escape");
        ui.up(target);
        ui.shell(|shell, _, cx| {
            shell.state.sidebar.expanded_folders.clear();
            cx.notify();
        });
        ui.frame();
    }
}

#[test]
fn split_indicator_follows_a_resized_pane_under_a_still_pointer() {
    let ui = Ui::new();
    let pane = ui.bounds("desktop.pane.0");
    let edge = point(pane.right() - px(20.0), pane.center().y);
    ui.hover_drag(&list("doc-sync"), edge);
    let right = || {
        ui.shell(|shell, _, _| {
            let area = shell.dnd.session.as_ref().and_then(|s| s.split_area);
            area.map(|area| f32::from(area.right()))
        })
    };
    assert_eq!(right(), Some(1440.0));
    let mut window = ui.window.clone();
    window.resize(size(px(1500.0), px(1400.0)));
    ui.frame();
    ui.frame();
    assert_eq!(right(), Some(1500.0));
    let bar = ui.bounds("desktop.dnd.split_indicator");
    assert_eq!(f32::from(bar.right()), 1500.0);
    ui.key("escape");
    ui.up(edge);
}

#[test]
fn app_tab_drag_leaves_the_strip_vertically_and_drops_on_the_sidebar_only() {
    let ui = Ui::new();
    ui.shell(|shell, _, cx| {
        for section in [SidebarSection::Favorites, SidebarSection::Folders] {
            shell.state.sidebar.toggle_section(section);
        }
        shell
            .state
            .open_app_tab(crate::split_view::DocViewMode::Page);
        shell
            .state
            .navigate_active_pane(DesktopRoute::Doc("doc-board".into()));
        cx.notify();
    });
    ui.frame();
    let tabs = ui.shell(|shell, _, _| {
        shell.state.split.panes[0]
            .tabs
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>()
    });
    let tab = ui.bounds("desktop.app_tabs.tab.1").center();
    // A straight vertical drag to a pane edge does not split the tab.
    let pane = ui.bounds("desktop.pane.0");
    let edge = point(pane.right() - px(20.0), pane.center().y);
    ui.down(tab);
    ui.mv(point(tab.x, pane.center().y));
    ui.mv(edge);
    assert!(!ui.has("desktop.dnd.split_indicator"));
    ui.up(edge);
    // A straight vertical drag to a tag tags the document of the tab.
    let tag = ui.bounds(&row("tag", "release")).center();
    ui.down(tab);
    ui.mv(point(tab.x, tag.y));
    ui.mv(tag);
    assert!(ui.preview_visible());
    assert!(!ui.has("desktop.app_tabs.drop_indicator"));
    ui.up(tag);
    ui.shell(|shell, _, _| {
        assert_eq!(shell.state.split.panes.len(), 1);
        let tags = &shell
            .state
            .store
            .get_doc("doc-board")
            .expect("doc")
            .meta
            .tags;
        assert!(tags.iter().any(|tag| tag == "release"));
        let after: Vec<_> = shell.state.split.panes[0]
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(after, tabs);
        assert!(shell.dnd.session.is_none());
    });
    assert_eq!(ui.writes(), 1);
}

#[test]
fn tab_reorder_release_after_a_cancel_without_a_move_keeps_the_order() {
    #[derive(Debug, Clone, Copy)]
    enum Release {
        Plain,
        ReadOnly,
        Blurred,
        Reactivated,
        Modal,
    }
    for release in [
        Release::Plain,
        Release::ReadOnly,
        Release::Blurred,
        Release::Reactivated,
        Release::Modal,
    ] {
        let ui = Ui::new();
        ui.open_doc_tab("doc-board");
        if matches!(release, Release::ReadOnly) {
            ui.shell(|shell, _, cx| {
                shell.state.store.sqlite_backing =
                    Some(crate::sqlite_loader::SqliteLazyBacking::new(
                        std::path::PathBuf::from("readonly.affine"),
                        "ws-ro",
                        0,
                    ));
                cx.notify();
            });
            ui.frame();
        }
        let before = ui.tab_ids();
        let from = ui.bounds("desktop.app_tabs.tab.1").center();
        let to = point(ui.bounds("desktop.app_tabs.tab.0").left() + px(8.0), from.y);
        ui.down(from);
        ui.mv(to);
        assert!(ui.has("desktop.app_tabs.drop_indicator"), "{release:?}");
        match release {
            Release::Plain | Release::ReadOnly => {}
            Release::Blurred => ui.shell(|shell, _, cx| shell.refresh_drag_target(false, cx)),
            Release::Reactivated => {
                ui.shell(|shell, _, cx| shell.refresh_drag_target(false, cx));
                ui.frame();
            }
            Release::Modal => ui.shell(|shell, window, cx| {
                assert!(shell.confirm_drag_to_trash("doc-sync", window, cx));
            }),
        }
        // No pointer move comes between the cancel and the release.
        ui.up(to);
        let moved = matches!(release, Release::Plain | Release::ReadOnly);
        let expected = if moved {
            vec![before[1], before[0]]
        } else {
            before.clone()
        };
        assert_eq!(ui.tab_ids(), expected, "{release:?}");
        ui.shell(|shell, _, _| assert!(shell.dnd.session.is_none(), "{release:?}"));
    }
}

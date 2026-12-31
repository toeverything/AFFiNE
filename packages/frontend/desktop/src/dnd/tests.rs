//! Drop matrix, split view, app tab, cancel, and hover expansion tests of the drag session.

use std::{rc::Rc, time::Duration};

use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    AnyWindowHandle, ApplicationHandle, Bounds, Context, HeadlessPlatform, HeadlessWindow,
    Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, Window, WindowHandle, point, px, size,
};
use ui_tokens::ThemeMode;

use super::*;
use crate::{
    DesktopAppState, doc_store::LocalUpdates, editor_host::tests::open_test_shell,
    split_view::DesktopRoute,
};

const NOW: i64 = 1_764_400_000_000;
const DATE: &str = "2026-12-02";

pub(super) struct Ui {
    pub(super) platform: Rc<HeadlessPlatform>,
    pub(super) app: ApplicationHandle,
    pub(super) handle: WindowHandle<DesktopShellView>,
    pub(super) window: HeadlessWindow,
    pub(super) disk: Rc<LocalUpdates>,
}

impl Ui {
    pub(super) fn new() -> Self {
        let disk = Rc::new(LocalUpdates::default());
        let (mut state, sessions) =
            DesktopAppState::open_local(&disk.0.borrow(), ThemeMode::Light, DATE, NOW)
                .expect("local workspace");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let (platform, app, handle, window) = open_test_shell(state, 1440, 1400);
        let ui = Self {
            platform,
            app,
            handle,
            window,
            disk,
        };
        let disk = ui.disk.clone();
        ui.shell(|shell, _, cx| {
            shell.bind_local_workspaces(sessions, disk, NOW, cx);
        });
        ui.frame();
        ui
    }

    pub(super) fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    pub(super) fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop shell"))
    }

    /// Build the whole shell again: a frame that redraws only the preview or the tab strip
    /// records no snapshot of the other elements.
    pub(super) fn snapshot_frame(&self) {
        self.shell(|_, _, cx| cx.notify());
        self.window.request_frame();
    }

    pub(super) fn preview_visible(&self) -> bool {
        self.shell(|shell, _, cx| shell.dnd.preview.read(cx).visible)
    }

    pub(super) fn has(&self, id: &str) -> bool {
        self.snapshot_frame();
        self.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    pub(super) fn bounds(&self, id: &str) -> Bounds<Pixels> {
        self.snapshot_frame();
        self.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let area = elements
                .get(id)
                .unwrap_or_else(|| {
                    let near: Vec<_> = elements
                        .keys()
                        .filter(|key| {
                            key.starts_with("desktop.sidebar.")
                                || key.starts_with("desktop.app_tabs.tab")
                        })
                        .collect();
                    panic!("no element {id}: {near:?}")
                })
                .bounds;
            Bounds::new(
                point(px(area.x), px(area.y)),
                size(px(area.width), px(area.height)),
            )
        })
    }

    pub(super) fn mv(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        self.frame();
    }

    pub(super) fn down(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
    }

    pub(super) fn up(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.frame();
    }

    pub(super) fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                })
                .expect("desktop window");
        });
        self.frame();
    }

    /// Press on `from`, move past the threshold, and stop over `to`.
    pub(super) fn hover_drag(&self, from: &str, to: Point<Pixels>) {
        let start = self.bounds(from).center();
        self.down(start);
        self.mv(point(start.x + px(8.0), start.y + px(8.0)));
        self.mv(to);
    }

    pub(super) fn drag(&self, from: &str, to: Point<Pixels>) {
        self.hover_drag(from, to);
        self.up(to);
    }

    pub(super) fn writes(&self) -> u64 {
        self.shell(|shell, _, _| shell.dnd.writes)
    }

    pub(super) fn advance(&self, ms: u64) {
        self.platform.advance_clock(Duration::from_millis(ms));
        self.frame();
    }

    pub(super) fn reopen(&self) -> DesktopAppState {
        self.shell(|shell, _, _| shell.flush_persistence());
        DesktopAppState::open_local(&self.disk.0.borrow(), ThemeMode::Light, DATE, NOW + 1)
            .expect("cold open")
            .0
    }
}

pub(super) fn row(prefix: &str, id: &str) -> String {
    format!("desktop.sidebar.{prefix}.{id}")
}

pub(super) fn list(id: &str) -> String {
    format!("desktop.list.doc.{id}")
}

#[test]
fn sidebar_drop_matrix_writes_once_dedupes_and_survives_a_cold_open() {
    let ui = Ui::new();
    let filters = ui.shell(|shell, _, cx| {
        let store = &mut shell.state.store;
        for id in ["doc-arch", "doc-sync"] {
            store.toggle_favorite(id);
        }
        cx.notify();
        store
            .collection_record("col-rust-core")
            .expect("collection")
            .filters
    });
    ui.frame();
    assert!(!filters.is_empty());

    // Empty Favorites: one write, then the document is a favorite.
    let favorites = ui.bounds("desktop.sidebar.sec.favorites");
    let empty = point(favorites.center().x, favorites.bottom() + px(40.0));
    ui.drag(&list("doc-board"), empty);
    assert_eq!(ui.writes(), 1);
    let favorite = FavoriteRef::new(FavoriteKind::Doc, "doc-board");
    ui.shell(|shell, _, _| assert!(shell.state.store.is_favorite(&favorite)));

    // Collection Inside: the document joins the allow list and the filters stay.
    ui.drag(
        &list("doc-sync"),
        ui.bounds(&row("col", "col-rust-core")).center(),
    );
    // Tag: the document gets the tag.
    ui.drag(&list("doc-sync"), ui.bounds(&row("tag", "design")).center());
    // Document Inside: the favorite links the dragged document as a child.
    ui.drag(
        &list("doc-sync"),
        ui.bounds(&row("fav", "doc-board")).center(),
    );
    assert_eq!(ui.writes(), 4);
    // Repeated drops change nothing and write nothing.
    for target in [
        row("col", "col-rust-core"),
        row("tag", "design"),
        row("fav", "doc-board"),
    ] {
        ui.drag(&list("doc-sync"), ui.bounds(&target).center());
    }
    // A document never links itself.
    ui.drag(
        &list("doc-board"),
        ui.bounds(&row("fav", "doc-board")).center(),
    );
    assert_eq!(ui.writes(), 4);

    // Trash: Cancel writes nothing; Delete checks the document again and trashes it.
    ui.drag(
        &list("doc-journal-today"),
        ui.bounds("desktop.sidebar.trash").center(),
    );
    assert!(ui.has("desktop.header.trash.confirm"));
    ui.key("escape");
    ui.shell(|shell, _, _| assert!(shell.state.is_openable_doc("doc-journal-today")));
    ui.drag(
        &list("doc-journal-today"),
        ui.bounds("desktop.sidebar.trash").center(),
    );
    let confirm = ui.bounds("desktop.header.trash.confirm").center();
    ui.window.simulate_click(confirm);
    ui.frame();
    ui.shell(|shell, _, _| assert!(!shell.state.is_openable_doc("doc-journal-today")));

    let reopened = ui.reopen();
    let store = &reopened.store;
    assert!(store.is_favorite(&favorite));
    let collection = store
        .collection_record("col-rust-core")
        .expect("collection");
    assert_eq!(collection.allow_list, ["doc-sync"]);
    assert_eq!(collection.filters, filters);
    let sync = &store.get_doc("doc-sync").expect("doc-sync").meta;
    assert_eq!(sync.tags.iter().filter(|tag| *tag == "design").count(), 1);
    let board = &store.get_doc("doc-board").expect("doc-board").meta;
    assert_eq!(
        board
            .outgoing_refs
            .iter()
            .filter(|id| *id == "doc-sync")
            .count(),
        1
    );
    assert!(
        store
            .get_doc("doc-journal-today")
            .expect("journal")
            .meta
            .trashed
    );
}

#[test]
fn drop_parity_favorites_header_adds_first_and_keeps_one_row_per_entity() {
    let ui = Ui::new();
    for (source, target) in [
        (
            list("doc-board"),
            FavoriteRef::new(FavoriteKind::Doc, "doc-board"),
        ),
        (
            row("tag", "release"),
            FavoriteRef::new(FavoriteKind::Tag, "release"),
        ),
        (
            row("col", "col-rust-core"),
            FavoriteRef::new(FavoriteKind::Collection, "col-rust-core"),
        ),
        (
            row("folder", "f-eng"),
            FavoriteRef::new(FavoriteKind::Folder, "f-eng"),
        ),
    ] {
        for _ in 0..2 {
            let header = ui.bounds("desktop.sidebar.sec.favorites").center();
            ui.drag(&source, header);
            ui.shell(|shell, _, _| {
                let views = shell.state.store.views();
                assert_eq!(views.favorites.first(), Some(&target));
                assert_eq!(
                    views.favorites.iter().filter(|row| **row == target).count(),
                    1
                );
            });
        }
    }
    assert_eq!(ui.writes(), 4);
    assert_eq!(ui.reopen().store.views().favorites[0].id, "f-eng");
}

#[test]
fn drop_parity_organize_header_does_not_move_nested_folders() {
    let ui = Ui::new();
    let at = ui.bounds("desktop.sidebar.sec.folders").center();
    ui.drag(&row("folder", "f-desktop"), at);
    assert_eq!(ui.writes(), 0);
    ui.shell(|shell, _, _| {
        let child = shell
            .state
            .store
            .folder_rows
            .iter()
            .find(|row| row.id == "f-desktop")
            .unwrap();
        assert_eq!(child.parent_id.as_deref(), Some("f-eng"));
    });
}

#[test]
fn folder_row_edges_move_a_nested_folder_back_to_root() {
    for only_parent in [false, true] {
        for before in [false, true] {
            let ui = Ui::new();
            if only_parent {
                ui.shell(|shell, _, cx| {
                    shell.state.store.delete_folder_subtree("f-specs");
                    cx.notify();
                });
                ui.frame();
            }
            let target = if only_parent { "f-eng" } else { "f-specs" };
            let anchor = ui.bounds(&row("folder", target));
            let y = if before {
                anchor.top() + px(3.0)
            } else {
                anchor.bottom() - px(3.0)
            };
            ui.drag(&row("folder", "f-desktop"), point(anchor.center().x, y));
            let reopened = ui.reopen();
            let find = |id: &str| {
                reopened
                    .store
                    .folder_rows
                    .iter()
                    .find(|row| row.id == id)
                    .unwrap()
            };
            let moved = find("f-desktop");
            assert!(moved.parent_id.is_none());
            assert_eq!(moved.index < find(target).index, before);
        }
    }
}

#[test]
fn drop_parity_tab_strip_opens_and_selects_each_supported_entity_at_the_pointer() {
    for (source, route) in [
        (list("doc-sync"), DesktopRoute::Doc("doc-sync".into())),
        (row("tag", "release"), DesktopRoute::Tag("release".into())),
        (
            row("col", "col-rust-core"),
            DesktopRoute::Collection("col-rust-core".into()),
        ),
    ] {
        for (target, expected) in [(0, 0), (1, 1), (2, 1), (3, 2)] {
            let ui = Ui::new();
            ui.shell(|shell, _, cx| {
                shell
                    .state
                    .open_app_tab(crate::split_view::DocViewMode::Page);
                cx.notify();
            });
            let first = ui.bounds("desktop.app_tabs.tab.0");
            let strip = ui.bounds("desktop.app_tabs");
            let at = match target {
                0 => point(first.left() + px(10.0), first.center().y),
                1 => point(first.right() - px(10.0), first.center().y),
                2 => point(first.right() + px(2.0), first.center().y),
                _ => point(strip.right() - px(60.0), strip.center().y),
            };
            ui.hover_drag(&source, at);
            assert!(ui.has("desktop.app_tabs.drop_indicator"));
            ui.up(at);
            ui.shell(|shell, _, _| {
                let pane = &shell.state.split.panes[0];
                assert_eq!(pane.tabs.len(), 3, "{source} at {target}");
                assert_eq!(pane.active_tab, expected);
                assert_eq!(pane.active_route(), &route);
            });
        }
    }
}

#[test]
fn drop_parity_split_edges_open_groups_and_warn_for_folders() {
    for (source, route) in [
        (
            row("tag", "release"),
            Some(DesktopRoute::Tag("release".into())),
        ),
        (
            row("col", "col-rust-core"),
            Some(DesktopRoute::Collection("col-rust-core".into())),
        ),
        (row("folder", "f-eng"), None),
    ] {
        for left in [true, false] {
            let ui = Ui::new();
            let pane = ui.bounds("desktop.pane.0");
            let x = if left {
                pane.left() + px(10.0)
            } else {
                pane.right() - px(10.0)
            };
            let at = point(x, pane.center().y);
            ui.hover_drag(&source, at);
            assert_eq!(ui.has("desktop.dnd.split_indicator"), route.is_some());
            ui.up(at);
            ui.shell(|shell, _, _| {
                if let Some(route) = &route {
                    assert_eq!(shell.state.split.panes.len(), 2, "{source}");
                    assert_eq!(shell.state.split.active_pane, usize::from(!left));
                    assert_eq!(shell.state.split.active().active_route(), route);
                } else {
                    assert_eq!(shell.state.split.panes.len(), 1);
                }
            });
            let card = "desktop.notify.card.split-folder-warning";
            assert_eq!(ui.has(card), route.is_none());
            if route.is_none() {
                ui.shell(|_, window, _| {
                    assert_eq!(
                        window.frame_snapshot().elements[card].text.as_deref(),
                        Some("Tips")
                    );
                });
            }
        }
    }
}

#[test]
fn split_edges_open_views_beside_the_target_pane_and_stop_at_three() {
    // Layout: insert left of the first pane, right of a pane, and refuse a fourth pane.
    let scope = affine_client::Scope::new("u", "https://app.affine.pro", "ws");
    let doc = |id: &str| DesktopRoute::Doc(id.into());
    let mut split = crate::split_view::SplitLayout::single(
        scope.clone(),
        doc("a"),
        crate::split_view::DocViewMode::Page,
    );
    split.panes[0].push_tab(
        scope.clone(),
        doc("t2"),
        crate::split_view::DocViewMode::Page,
    );
    split.sync_app_tab();
    let first = split.panes[0].id;
    let tabs: Vec<_> = split.panes[0].tabs.iter().map(|tab| tab.id).collect();
    let mode = crate::split_view::DocViewMode::Page;
    for (target, edge, route, expected) in [
        (first, SplitEdge::Left, doc("b"), Some(0)),
        (first, SplitEdge::Right, doc("c"), Some(2)),
        (first, SplitEdge::Right, doc("d"), None),
    ] {
        assert_eq!(
            split.open_in_split_at(scope.clone(), target, edge, route, mode),
            expected
        );
    }
    let routes: Vec<_> = split
        .panes
        .iter()
        .map(|p| p.active_route().clone())
        .collect();
    assert_eq!(routes, [doc("b"), doc("t2"), doc("c")]);
    // The app tabs stay on the first pane, and the tab keeps its ID.
    assert_eq!(
        split.panes[0].tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
        tabs
    );
    assert_eq!(split.panes[1].tabs.len(), 1);
    assert_eq!(split.active_pane, 2);

    // Shell: list row to the right edge, then to the seam, then a full layout.
    let ui = Ui::new();
    let pane = ui.bounds("desktop.pane.0");
    let right = point(pane.right() - px(20.0), pane.center().y);
    ui.hover_drag(&list("doc-sync"), right);
    assert!(ui.has("desktop.dnd.split_indicator"));
    assert!(ui.preview_visible());
    ui.up(right);
    ui.shell(|shell, _, _| {
        assert_eq!(shell.state.split.panes.len(), 2);
        assert_eq!(shell.state.split.active_pane, 1);
        let route = shell.state.split.active().active_route();
        assert_eq!(route, &DesktopRoute::Doc("doc-sync".into()));
    });
    let left = ui.bounds("desktop.pane.0");
    let seam_from_left = point(left.right() - px(10.0), left.center().y);
    let seam_from_right = point(left.right() + px(10.0), left.center().y);
    let targets: Vec<_> = [seam_from_left, seam_from_right]
        .map(|at| {
            ui.hover_drag(&list("doc-board"), at);
            let target = ui.shell(|shell, _, _| shell.dnd.session.as_ref()?.target.clone());
            ui.key("escape");
            ui.up(at);
            target
        })
        .into();
    assert!(targets[0].is_some());
    assert_eq!(targets[0], targets[1], "a seam is one target");
    ui.drag(&list("doc-board"), seam_from_left);
    ui.shell(|shell, _, _| {
        let routes: Vec<_> = shell
            .state
            .split
            .panes
            .iter()
            .map(|p| p.active_route().clone())
            .collect();
        assert_eq!(routes[1], DesktopRoute::Doc("doc-board".into()));
        assert_eq!(shell.state.split.active_pane, 1);
    });
    let full = ui.bounds("desktop.pane.2");
    let edge = point(full.right() - px(10.0), full.center().y);
    ui.hover_drag(&list("doc-arch"), edge);
    assert!(!ui.has("desktop.dnd.split_indicator"));
    ui.up(edge);
    ui.shell(|shell, _, _| assert_eq!(shell.state.split.panes.len(), 3));
}

#[test]
fn folders_warn_and_app_tabs_do_not_open_split_views() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, DATE);
    let pane = state.split.panes[0].id;
    let target = DropTarget {
        zone: DropZone::Pane(pane),
        edge: Edge::Inside,
        split: Some(SplitEdge::Right),
        expand: None,
    };
    let folder = DragSource {
        entity: DragEntity::Folder("f-eng".into()),
        origin: DragOrigin::TreeRow("f-eng".into()),
    };
    let tab = DragSource::doc("doc-arch", DragOrigin::AppTab { pane, tab: 1 });
    let list = DragSource::doc("doc-arch", DragOrigin::List);
    assert_eq!(
        dispatch::plan(&folder, &target, &state, false, true),
        Some(dispatch::DropPlan::SplitFolderWarning),
    );
    assert_eq!(dispatch::plan(&tab, &target, &state, false, true), None);
    assert!(matches!(
        dispatch::plan(&list, &target, &state, false, true),
        Some(dispatch::DropPlan::Split { .. })
    ));
}

#[test]
fn readonly_dispatch_plan_rejects_write_zones_and_keeps_split() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, DATE);
    let pane = state.split.panes[0].id;
    let doc = DragSource::doc("doc-arch", DragOrigin::List);
    let folder_target = DropTarget {
        zone: DropZone::Folder("f-specs".into()),
        edge: Edge::Inside,
        split: None,
        expand: None,
    };
    let pane_target = DropTarget {
        zone: DropZone::Pane(pane),
        edge: Edge::Inside,
        split: Some(SplitEdge::Right),
        expand: None,
    };
    assert!(dispatch::plan(&doc, &folder_target, &state, false, true).is_some());
    assert!(dispatch::plan(&doc, &folder_target, &state, true, true).is_none());
    assert!(matches!(
        dispatch::plan(&doc, &pane_target, &state, true, false),
        Some(dispatch::DropPlan::Split { .. })
    ));
}

#[test]
fn every_cancel_path_drops_the_late_release_without_a_write() {
    #[derive(Debug, Clone, Copy)]
    enum Cancel {
        Escape,
        SourceDeleted,
        WorkspaceSwitch,
        TargetPaneClosed,
    }
    for cancel in [
        Cancel::Escape,
        Cancel::SourceDeleted,
        Cancel::WorkspaceSwitch,
        Cancel::TargetPaneClosed,
    ] {
        let ui = Ui::new();
        let target = match cancel {
            Cancel::TargetPaneClosed => {
                ui.shell(|shell, _, cx| {
                    shell.state.open_doc_in_split("doc-arch");
                    cx.notify();
                });
                ui.frame();
                let pane = ui.bounds("desktop.pane.1");
                point(pane.right() - px(10.0), pane.center().y)
            }
            _ => ui.bounds(&row("tag", "design")).center(),
        };
        ui.hover_drag(&list("doc-sync"), target);
        ui.shell(|shell, _, _| {
            assert!(
                shell
                    .dnd
                    .session
                    .as_ref()
                    .is_some_and(|s| s.target.is_some())
            )
        });
        match cancel {
            Cancel::Escape => ui.key("escape"),
            Cancel::SourceDeleted => ui.shell(|shell, _, cx| {
                shell.state.trash_doc("doc-sync");
                cx.notify();
            }),
            Cancel::WorkspaceSwitch => ui.shell(|shell, _, cx| {
                shell.state.switch_workspace(1);
                cx.notify();
            }),
            Cancel::TargetPaneClosed => ui.shell(|shell, _, cx| {
                shell.state.split.close_pane(1);
                cx.notify();
            }),
        }
        ui.frame();
        ui.mv(target);
        ui.up(target);
        assert_eq!(ui.writes(), 0, "{cancel:?}");
        ui.shell(|shell, _, _| {
            assert!(shell.dnd.session.is_none(), "{cancel:?}");
            let panes = shell.state.split.panes.len();
            assert!(panes <= 2, "{cancel:?}");
        });
    }
}

#[test]
fn hover_expands_a_collapsed_row_once_after_exactly_one_second() {
    let ui = Ui::new();
    let (a, b) = ui.shell(|shell, _, cx| {
        let store = &mut shell.state.store;
        let a = store.create_folder("Alpha", None);
        let b = store.create_folder("Beta", None);
        store.move_doc_to_folder("doc-board", Some(&a));
        store.move_doc_to_folder("doc-board", Some(&b));
        shell.state.sidebar.expanded_folders.clear();
        cx.notify();
        (a, b)
    });
    ui.frame();
    let open = |id: &str| ui.shell(|shell, _, _| shell.state.sidebar.expanded_folders.contains(id));
    let center = |id: &str| ui.bounds(&row("folder", id)).center();
    let end = |ui: &Ui, at| {
        ui.key("escape");
        ui.up(at);
        ui.shell(|shell, _, cx| {
            shell.state.sidebar.expanded_folders.clear();
            cx.notify();
        });
        ui.frame();
    };

    // 999 ms: still collapsed. 1000 ms: expanded once; collapsing it again stays collapsed.
    ui.hover_drag(&list("doc-sync"), center(&a));
    ui.advance(999);
    assert!(!open(&a));
    ui.advance(1);
    assert!(open(&a));
    ui.shell(|shell, _, cx| {
        shell.state.sidebar.toggle_folder(&a);
        cx.notify();
    });
    ui.frame();
    ui.advance(2_000);
    assert!(!open(&a));
    end(&ui, center(&a));

    // A -> B -> A: the first hover of A never fires; the second starts the time again.
    ui.hover_drag(&list("doc-sync"), center(&a));
    ui.advance(500);
    ui.mv(center(&b));
    ui.advance(300);
    ui.mv(center(&a));
    ui.advance(700);
    assert!(!open(&a) && !open(&b));
    ui.advance(300);
    assert!(open(&a) && !open(&b));
    end(&ui, center(&a));

    // Leaving the row at 999 ms, a cancel, a removed source, and a row that scrolls away
    // under a still pointer all stop the expansion.
    for step in 0..4 {
        ui.hover_drag(&list("doc-sync"), center(&a));
        ui.advance(999);
        match step {
            0 => ui.mv(point(center(&a).x, center(&a).y + px(200.0))),
            1 => ui.key("escape"),
            2 => ui.shell(|shell, _, cx| {
                shell.state.trash_doc("doc-sync");
                cx.notify();
            }),
            _ => ui.shell(|shell, _, cx| {
                // The rows above close, so other rows move under the pointer.
                let section = crate::sidebar::SidebarSection::Favorites;
                shell.state.sidebar.toggle_section(section);
                cx.notify();
            }),
        }
        ui.frame();
        ui.advance(1_000);
        assert!(!open(&a), "step {step}");
        end(&ui, center(&a));
        if step == 2 {
            ui.shell(|shell, _, cx| {
                shell.state.store.restore_doc("doc-sync", NOW);
                cx.notify();
            });
            ui.frame();
        }
    }
}

#[test]
fn hot_drag_moves_rebuild_only_the_preview_and_write_nothing() {
    use std::cell::Cell;

    let ui = Ui::new();
    let pane = ui.bounds("desktop.pane.0");
    let start = pane.center();
    ui.hover_drag(&list("doc-sync"), start);
    let (shell_notes, preview_notes) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (meta, preview) = ui.shell(|shell, _, _| {
        (
            shell.state.store.derived.meta_rev,
            shell.dnd.preview.clone(),
        )
    });
    let _subscriptions = ui.app.update(|cx| {
        let entity = shell_entity(&ui, cx);
        let (a, b) = (shell_notes.clone(), preview_notes.clone());
        [
            cx.observe(&entity, move |_, _| a.set(a.get() + 1)),
            cx.observe(&preview, move |_, _| b.set(b.get() + 1)),
        ]
    });
    for step in 1..=60 {
        let offset = px(step as f32);
        ui.mv(point(start.x + offset, start.y + offset));
    }
    assert_eq!(shell_notes.get(), 0, "hot moves rebuild the shell");
    assert_eq!(preview_notes.get(), 60);
    ui.key("escape");
    ui.up(start);
    assert_eq!(ui.writes(), 0);
    ui.shell(|shell, _, _| assert_eq!(shell.state.store.derived.meta_rev, meta));
}

fn shell_entity(ui: &Ui, cx: &ui::App) -> ui::Entity<DesktopShellView> {
    ui.handle.entity(cx).expect("desktop shell entity")
}

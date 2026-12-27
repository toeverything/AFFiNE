//! Sidebar hover and tooltip updates that skip the shell render.

use std::time::Duration;

use super::{Harness, RENDERS, assert_pixels_eq, seed_multi_heading_state};
use crate::{DesktopAppState, DocViewMode, SidebarSection};

#[test]
fn disabling_window_retention_rebuilds_both_sidebars_at_the_same_size() {
    let (state, _, _, _) = seed_multi_heading_state();
    let h = Harness::new(true, state);
    h.shell(|_, window, _| window.set_view_retention(false));
    h.settle();
    let sidebar = h.bounds("desktop.sidebar");
    let inspector = h.bounds("desktop.inspector");
    let selected_background = |h: &Harness| {
        h.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get("desktop.sidebar.fdoc.f-specs.doc-board")
                .and_then(|row| row.paint.as_ref()?.bg_rgba)
        })
    };
    let before = selected_background(&h);
    let has_snapshot =
        |id| h.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id));
    assert!(has_snapshot("desktop.inspector.heading.ret-heading-0"));
    h.shell(|shell, _, cx| {
        shell
            .state
            .open_doc_in_active_pane_with_mode("doc-board", Some(DocViewMode::Page));
        cx.notify();
    });
    h.frame();
    assert_eq!(h.bounds("desktop.sidebar"), sidebar);
    assert_eq!(h.bounds("desktop.inspector"), inspector);
    assert_ne!(selected_background(&h), before);
    assert!(has_snapshot("desktop.inspector.heading.h2-board"));
    assert!(!has_snapshot("desktop.inspector.heading.ret-heading-0"));
}

#[test]
fn sidebar_tree_row_hover_updates_locally_without_shell_rebuild_and_matches_unretained_pixels() {
    let run = |retained: bool| -> Vec<(&'static str, String, Vec<u8>)> {
        let (state, _, _, _) = seed_multi_heading_state();
        let h = Harness::new(retained, state);
        let mut row_ids: Vec<String> = h.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .keys()
                .filter(|k| {
                    k.starts_with("desktop.sidebar.fdoc.")
                        || k.starts_with("desktop.sidebar.fav_doc.")
                })
                .cloned()
                .collect()
        });
        row_ids.sort();
        assert!(
            row_ids.len() >= 2,
            "expected at least 2 visible sidebar tree doc rows, got {row_ids:?}"
        );
        let row_a = h.bounds(&row_ids[0]).center();
        let row_b = h.bounds(&row_ids[1]).center();
        let center = h.editor_center();

        let all_docs = h.bounds("desktop.sidebar.all_docs").center();
        let mut captures = Vec::new();
        h.hover(row_a);
        h.settle();
        h.reset_render_counts();
        let mut shell_before = RENDERS.get();

        // 1. Hover second tree row from first tree row: 0 shell rebuilds, 1 left sidebar local update.
        h.hover(row_b);
        assert!(h.shell(|s, _, _| s.state.sidebar.hovered_row.is_some()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "hover row B must skip shell");
            assert_eq!(h.render_counts(), (1, 0));
            assert!(h.shell(|s, _, _| s.retained_sidebars.sidebar_needs_clean_rebuild.get()));
        }
        let (snap, px) = h.capture();
        captures.push(("hover_row_b", snap, px));
        h.hover(row_a);
        assert!(h.shell(|s, _, _| s.state.sidebar.hovered_row.is_some()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "hover row A must skip shell");
            assert_eq!(h.render_counts(), (2, 0));
        }
        let (snap, px) = h.capture();
        captures.push(("hover_row_a", snap, px));
        h.hover(all_docs);
        assert!(h.shell(|s, _, _| s.state.sidebar.hovered_row.is_none()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "unhover must skip shell");
            assert_eq!(h.render_counts(), (3, 0));
        }
        let (snap, px) = h.capture();
        captures.push(("unhover_to_sidebar", snap, px));
        h.notify(|s| s.state.sidebar.workspace_menu_open = true);
        if retained {
            assert!(h.shell(|s, _, _| s.retained_sidebars.sidebar_key.is_none()));
        }
        h.hover(row_a);
        let (snap, px) = h.capture();
        captures.push(("hover_row_a_fail_open", snap, px));
        h.notify(|s| s.state.sidebar.dismiss_popups());
        h.hover(all_docs);
        h.settle();

        // 5. Hover row B, trigger a shell render, then scroll editor: verifies `needs_clean_rebuild`
        //    scrubs `shell` from `SidebarPanelView` dependencies so subsequent editor scroll skips both.
        h.hover(row_b);
        h.notify(|_| {});
        if retained {
            assert!(!h.shell(|s, _, _| s.retained_sidebars.sidebar_needs_clean_rebuild.get()));
        }
        h.hover(center);
        h.settle();
        h.reset_render_counts();
        shell_before = RENDERS.get();
        h.wheel(center, 0.0, -8.0, false);
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "post-hover scroll skips shell");
            assert_eq!(h.render_counts(), (0, 0));
        }

        captures
    };

    let retained = run(true);
    let unretained = run(false);
    assert_eq!(retained.len(), unretained.len());
    for ((label_r, snap_r, px_r), (label_u, snap_u, px_u)) in retained.into_iter().zip(unretained) {
        assert_eq!(label_r, label_u);
        assert_eq!(snap_r, snap_u, "snapshot diverged at {label_r}");
        assert_pixels_eq(&px_r, &px_u, &format!("pixels diverged at {label_r}"));
    }
}

#[test]
fn sidebar_hover_with_stationary_pointer_rebuilds_sidebar_without_shell() {
    let run = |retained: bool| {
        let (state, _, _, _) = seed_multi_heading_state();
        let h = Harness::new(retained, state);
        let row_id = h.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .keys()
                .filter(|k| k.starts_with("desktop.sidebar.fdoc."))
                .min()
                .cloned()
                .expect("visible folder doc row")
        });
        h.hover(h.bounds(&row_id).center());
        let row_key = h
            .shell(|s, _, _| s.state.sidebar.hovered_row.clone())
            .expect("hovered_row");
        let center = h.editor_center();
        h.hover(center);
        h.settle();
        h.notify(|_| {});
        let (snap_rest, px_rest) = h.capture();
        h.reset_render_counts();
        let shell_before = RENDERS.get();
        let set_hover = |row| {
            h.app.update(|cx| {
                let root = h.handle.root(cx).expect("shell root");
                root.update(cx, |s, cx| {
                    s.state.sidebar.hovered_row = row;
                    s.notify_sidebar_hover(cx);
                });
            });
            h.frame();
        };
        set_hover(Some(row_key.clone()));
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "stationary hover skips shell");
            assert_eq!(h.render_counts(), (1, 0));
        }
        let (snap_on, px_on) = h.capture();
        assert_ne!(snap_on, snap_rest, "stationary hover must update snapshot");
        assert_ne!(px_on, px_rest, "stationary hover must update pixels");
        set_hover(None);
        if retained {
            assert_eq!(RENDERS.get(), shell_before, "stationary clear skips shell");
            assert_eq!(h.render_counts(), (2, 0));
        }
        let (snap_off, px_off) = h.capture();
        assert_eq!(snap_off, snap_rest);
        assert_pixels_eq(&px_off, &px_rest, "stationary clear pixels");
        (snap_on, px_on)
    };
    let (snap_r, px_r) = run(true);
    let (snap_u, px_u) = run(false);
    assert_eq!(snap_r, snap_u, "stationary hover snapshot diverged");
    assert_pixels_eq(&px_r, &px_u, "stationary hover pixels diverged");
}

#[test]
fn row_add_tooltips_skip_shell_rebuilds() {
    for (section, row) in [
        (
            SidebarSection::Collections,
            "desktop.sidebar.col.col-rust-core",
        ),
        (SidebarSection::Tags, "desktop.sidebar.tag.rust"),
        (SidebarSection::Folders, "desktop.sidebar.folder.f-eng"),
        (
            SidebarSection::Folders,
            "desktop.sidebar.fdoc.f-specs.doc-board",
        ),
    ] {
        let mut state = DesktopAppState::seed_showcase(ui_tokens::ThemeMode::Light, "2026-12-02");
        state.sidebar.expanded_sections = [section].into();
        let h = Harness::new(true, state);
        let row_center = h.bounds(row).center();
        let off_row = h.bounds("desktop.sidebar.all_docs").center();

        h.hover(off_row);
        h.settle();
        let before = RENDERS.get();
        for _ in 0..24 {
            h.hover(row_center);
            h.hover(off_row);
        }
        assert_eq!(
            RENDERS.get(),
            before,
            "{row}: shell rebuilds across 48 row transitions"
        );

        h.hover(row_center);
        h.hover(h.bounds("desktop.sidebar.node.add").center());
        h.platform.advance_clock(Duration::from_millis(600));
        h.settle();
        assert_eq!(RENDERS.get(), before, "{row}: tooltip must skip the shell");
        assert!(h.has_snapshot("desktop.sidebar.node.add.tooltip"), "{row}");
    }
}

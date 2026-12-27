use std::path::PathBuf;

use ui::{Modifiers, MouseButton, PlatformInput, PlatformWindow, point, px, size};

use super::{SidebarSection, TestShell};
use crate::{DesktopRoute, SplitLayout, sqlite_loader::SqliteLazyBacking};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    InPlace,
    NewTab,
    Split,
}

#[test]
fn sidebar_fixed_entries_open_in_place_a_new_tab_or_a_split_view_by_modifiers() {
    let platform = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let alt = Modifiers {
        alt: true,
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
    let clicks = [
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
        (1280, MouseButton::Left, alt, Outcome::Split),
        (639, MouseButton::Left, platform_alt, Outcome::InPlace),
    ];
    let entries = [
        ("desktop.sidebar.all_docs", DesktopRoute::AllDocs),
        ("desktop.sidebar.journals", DesktopRoute::Journals),
        ("desktop.sidebar.trash", DesktopRoute::Trash),
    ];
    // A read-only workspace opens the entries in the same way.
    let readonly_clicks = [
        (
            1280,
            MouseButton::Left,
            Modifiers::default(),
            Outcome::InPlace,
        ),
        (1280, MouseButton::Left, platform, Outcome::NewTab),
        (1280, MouseButton::Left, platform_alt, Outcome::Split),
    ];
    for (readonly, cases) in [
        (false, clicks.as_slice()),
        (true, readonly_clicks.as_slice()),
    ] {
        let app = TestShell::at_width(1280, false);
        let (start_route, start_mode) = app.shell(|view, _, _| {
            if readonly {
                view.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
                    PathBuf::from("readonly.affine"),
                    "ws-ro",
                    0,
                ));
            }
            let pane = view.state.split.active();
            (pane.active_route().clone(), pane.active_mode())
        });
        for ((entry, route), &(width, button, modifiers, outcome)) in entries
            .iter()
            .flat_map(|entry| cases.iter().map(move |click| (entry, click)))
        {
            let case = format!("{entry} {width} {button:?} {modifiers:?} readonly={readonly}");
            let viewport = size(px(width as f32), px(800.0));
            if app.window.bounds().size != viewport {
                app.window.clone().resize(viewport);
                app.frame();
            }
            let (initial_route, initial_tab, expected) = app.shell(|view, window, cx| {
                view.close_header_overlay(window, cx);
                window.blur(cx);
                view.state.split = SplitLayout::single(
                    view.state.current_scope(),
                    start_route.clone(),
                    start_mode,
                );
                view.state.sidebar.scroll_y = 0.0;
                view.state.sidebar.open = true;
                view.state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Others);
                let doc = view
                    .state
                    .store
                    .docs
                    .iter()
                    .find(|(_, doc)| doc.meta.journal_date.is_none() && !doc.meta.trashed)
                    .map(|(id, _)| id.clone())
                    .expect("a document that is not a journal");
                view.state.open_doc_in_active_pane(&doc);
                cx.notify();
                // `Journals` opens the journal of today when it exists.
                let today = view.state.today_date.clone();
                let expected = match route {
                    DesktopRoute::Journals => view
                        .state
                        .journal_doc_id(&today)
                        .map_or(DesktopRoute::Journals, |id| {
                            DesktopRoute::Doc(id.to_owned())
                        }),
                    route => route.clone(),
                };
                let pane = view.state.split.active();
                (pane.active_route().clone(), pane.active_tab().id, expected)
            });
            app.frame();
            app.shell(|view, _, cx| {
                view.state.sidebar.scroll_y = view.sidebar_rows().max_scroll();
                cx.notify();
            });
            app.frame();
            assert_eq!(
                app.shell(|view, _, _| view.is_workspace_readonly()),
                readonly
            );
            assert_ne!(initial_route, expected, "{case}");

            app.press(entry, button, modifiers);

            app.shell(|view, _, _| {
                let split = &view.state.split;
                let pane0 = &split.panes[0];
                match outcome {
                    Outcome::InPlace => {
                        assert_eq!(pane0.tabs.len(), 1, "{case}");
                        assert_eq!(pane0.active_tab().id, initial_tab, "{case}");
                        assert_eq!(split.panes.len(), 1, "{case}");
                        assert_eq!(pane0.active_route(), &expected, "{case}");
                    }
                    Outcome::NewTab => {
                        assert_eq!(pane0.tabs.len(), 2, "{case}");
                        assert_eq!(pane0.active_tab().id, initial_tab, "{case}");
                        assert_eq!(pane0.active_route(), &initial_route, "{case}");
                        assert_eq!(pane0.tabs[1].route, expected, "{case}");
                        assert_eq!(split.panes.len(), 1, "{case}");
                        assert_eq!(split.active_pane, 0, "{case}");
                    }
                    Outcome::Split => {
                        assert_eq!(pane0.tabs.len(), 1, "{case}");
                        assert_eq!(pane0.active_route(), &initial_route, "{case}");
                        assert_eq!(split.panes.len(), 2, "{case}");
                        assert_eq!(split.active_pane, 1, "{case}");
                        assert_eq!(split.panes[1].active_route(), &expected, "{case}");
                    }
                }
            });
        }
    }
}

#[test]
fn sidebar_resize_taller_clamps_scroll_y_so_first_wheel_up_is_not_swallowed() {
    for retain in [true, false] {
        let app = TestShell::at_size(1280, 360, false);
        let old_max = app.shell(|view, _, cx| {
            view.retained_sidebars.retain_sidebars = retain;
            view.state.sidebar.expanded_sections = [
                SidebarSection::Favorites,
                SidebarSection::Folders,
                SidebarSection::Collections,
                SidebarSection::Tags,
                SidebarSection::Others,
            ]
            .into();
            cx.notify();
            0.0_f32
        });
        let _ = old_max;
        app.frame();
        let old_max = app.shell(|view, _, cx| {
            let max = view.sidebar_rows().max_scroll();
            assert!(
                max > 40.0,
                "expected scrollable sidebar at 360px, got {max}"
            );
            view.state.sidebar.scroll_y = max;
            cx.notify();
            max
        });
        app.frame();

        app.window.clone().resize(size(px(1280.0), px(460.0)));
        app.frame();

        let new_max = app.shell(|view, _, _| {
            let new_max = view.sidebar_rows().max_scroll();
            assert!(
                new_max > 0.0 && new_max < old_max,
                "old={old_max} new={new_max}"
            );
            assert_eq!(
                view.state.sidebar.scroll_y, new_max,
                "resize taller must clamp stored scroll_y (retain={retain})"
            );
            new_max
        });

        let pos = app.center("desktop.sidebar.scroll");
        app.move_pointer(pos);
        app.window
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position: pos,
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(24.0))),
                ..Default::default()
            }));
        app.frame();
        app.shell(|view, _, _| {
            assert!(
                view.state.sidebar.scroll_y < new_max,
                "first wheel up must scroll immediately (retain={retain}, scroll_y={}, new_max={new_max})",
                view.state.sidebar.scroll_y
            );
        });
    }
}

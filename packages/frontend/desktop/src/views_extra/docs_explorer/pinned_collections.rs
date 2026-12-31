//! `All Docs` top `PinnedCollections` capsule bar (`All`, pinned collection pills, `+`, `Edit`).

use affine_i18n::Key;
use ui::{
    App, ClickEvent, Div, ElementId, InteractiveElement, ParentElement, Pixels, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{Controls, Menu, max_width, vertical_scroll};
use crate::{CLOSE_ICON_SVG, DesktopPalette, PLUS_ICON_SVG};

pub(super) fn render_pinned_collections(
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    app: &mut App,
) -> Stateful<Div> {
    let locale = controls.shell.read(app).state.locale();
    // Copy only the pinned collections that still exist, in their pinned order.
    let (pinned, active_id) = controls.update_ws_prefs(app, |prefs, ws, store| {
        let prefs = prefs.workspace_prefs(ws);
        let pinned: Vec<(String, String)> = prefs
            .pinned_collections
            .iter()
            .filter_map(|id| {
                let col = store.collections.iter().find(|col| col.id == *id)?;
                Some((id.clone(), col.name.clone()))
            })
            .collect();
        (pinned, prefs.active_pinned_collection.clone())
    });

    let all_active = active_id.is_none();
    let mut row = div()
        .id("desktop.explorer.pinned")
        .snapshot(
            ui::snap_id!("desktop.explorer.pinned"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .w_full();

    // `All` capsule
    row = row.child(
        div()
            .id("desktop.explorer.pinned.all")
            .snapshot(
                ui::snap_id!("desktop.explorer.pinned.all"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .min_w(px(46.0))
            .h(px(26.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .text_color(if all_active {
                palette.text_primary
            } else {
                palette.text_secondary
            })
            .bg(if all_active {
                palette.bg_surface
            } else {
                ui::transparent_black()
            })
            .cursor_pointer()
            .hover(move |s| s.text_color(palette.text_primary).bg(palette.hover_overlay))
            .child(Key::ShellWorkbenchAll.t(locale))
            .on_click({
                let controls = controls.clone();
                move |_: &ClickEvent, _, app| {
                    app.stop_propagation();
                    controls.set_active_pinned(None, app);
                }
            }),
    );

    // Pinned collection capsules
    for (col_id, name) in &pinned {
        let is_active = active_id.as_deref() == Some(col_id.as_str());
        let title = if name.trim().is_empty() {
            Key::ShellWorkbenchUntitled.t(locale).to_owned()
        } else {
            name.clone()
        };
        let id_for_select = col_id.clone();
        let id_for_remove = col_id.clone();
        let controls_select = controls.clone();
        let controls_remove = controls.clone();

        row = row.child(
            div()
                .id(ElementId::NamedInteger(
                    SharedString::new_static("explorer-pinned-item"),
                    ui::hash(col_id),
                ))
                .snapshot(
                    ui::snap_id!("desktop.explorer.pinned.item.{col_id}"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(title.clone())
                .min_w(px(46.0))
                .h(px(26.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .text_size(px(13.0))
                .text_color(if is_active {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .bg(if is_active {
                    palette.bg_surface
                } else {
                    ui::transparent_black()
                })
                .cursor_pointer()
                .hover(move |s| s.text_color(palette.text_primary).bg(palette.hover_overlay))
                .on_click(move |_: &ClickEvent, _, app| {
                    app.stop_propagation();
                    controls_select.set_active_pinned(Some(id_for_select.clone()), app);
                })
                .child(
                    max_width(div(), px(128.0))
                        .min_w(px(32.0))
                        .truncate()
                        .child(title),
                )
                .when(is_active && writable, |pill| {
                    pill.child(
                        div()
                            .id(ElementId::NamedInteger(
                                SharedString::new_static("explorer-pinned-remove"),
                                ui::hash(col_id),
                            ))
                            .snapshot(
                                ui::snap_id!("desktop.explorer.pinned.remove.{col_id}"),
                                Some(ui::snap_id!("desktop.workbench")),
                            )
                            .size(px(16.0))
                            .rounded(px(4.0))
                            .flex()
                            .flex_shrink(0.0)
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.hover_color))
                            .on_click(move |_: &ClickEvent, _, app| {
                                app.stop_propagation();
                                controls_remove.unpin_collection(&id_for_remove, app);
                            })
                            .child(
                                svg()
                                    .data(CLOSE_ICON_SVG)
                                    .size(px(12.0))
                                    .text_color(palette.text_secondary),
                            ),
                    )
                }),
        );
    }

    // `+` Add pinned collection button
    let add = div()
        .id("desktop.explorer.pinned.add")
        .snapshot(
            ui::snap_id!("desktop.explorer.pinned.add"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .track_focus(&controls.pinned_add_focus)
        .size(px(24.0))
        .rounded(px(4.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .child(
            svg()
                .data(PLUS_ICON_SVG)
                .size(px(16.0))
                .text_color(palette.text_secondary),
        );
    // `hiddenAdd`: the bar of temporary filters replaces the button.
    if controls.filters.read(app).filters.is_none() {
        row = row.child(controls.popup_button(add, Menu::AddPinnedCollection, app));
    }

    row = row.child(div().flex_1());

    // Edit active pinned collection rules
    if let Some(active_col_id) = active_id.filter(|_| writable) {
        let shell = controls.shell.clone();
        row = row.child(super::collection_create::add_doc_button(
            "desktop.explorer.pinned.add_doc",
            ui::snap_id!("desktop.explorer.pinned.add_doc"),
            controls,
            &active_col_id,
            palette,
        ));
        row = row.child(
            div()
                .id("desktop.explorer.pinned.edit")
                .snapshot(
                    ui::snap_id!("desktop.explorer.pinned.edit"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .size(px(24.0))
                .rounded(px(4.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_click(move |_: &ClickEvent, _, app| {
                    app.stop_propagation();
                    shell.update(app, |shell, cx| {
                        if shell.is_workspace_readonly() {
                            return;
                        }
                        shell.state.open_collection_editor(&active_col_id, None);
                        cx.notify();
                    });
                })
                .child(
                    svg()
                        .data(icons::EDIT.svg.as_bytes())
                        .size(px(16.0))
                        .text_color(palette.text_secondary),
                ),
        );
    }

    row
}

pub(super) fn render_add_pinned_menu(
    max_height: Pixels,
    controls: &Controls,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    app: &mut App,
) -> Stateful<Div> {
    let locale = controls.shell.read(app).state.locale();
    let (unpinned, no_collections) = controls.update_ws_prefs(app, |prefs, ws, store| {
        let pinned = &prefs.workspace_prefs(ws).pinned_collections;
        let unpinned: Vec<(String, String)> = store
            .collections
            .iter()
            .filter(|col| !pinned.contains(&col.id))
            .map(|col| (col.id.clone(), col.name.clone()))
            .collect();
        (unpinned, store.collections.is_empty())
    });
    use crate::widgets::menu_item::{
        MENU_GAP, MENU_ICON_SIZE, MENU_PADDING, MenuRowKind, menu_divider, menu_row,
        menu_surface_base,
    };

    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(MENU_GAP))
        .p(px(MENU_PADDING));
    let start = controls.clone();
    list = list
        .child(
            menu_row(
                "desktop.explorer.pinned.filter",
                Key::ShellWorkbenchFilter.t(locale),
                Some(icons::FILTER.svg.as_bytes()),
                MenuRowKind::Normal,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.explorer.pinned.filter"),
                Some(ui::snap_id!("desktop.explorer.menu")),
            )
            .on_click(move |_: &ClickEvent, window, app| {
                app.stop_propagation();
                start.start_filters(window, app);
            }),
        )
        .child(menu_divider(palette));
    if unpinned.is_empty() {
        list = list.child(
            div()
                .px(px(4.0))
                .py(px(6.0))
                .text_size(px(14.0))
                .text_color(palette.text_muted)
                .child(if no_collections {
                    Key::ShellWorkbenchNoCollections.t(locale)
                } else {
                    Key::ShellWorkbenchAll.t(locale)
                }),
        );
    } else {
        for (col_id, name) in unpinned {
            let title = if name.trim().is_empty() {
                Key::ShellWorkbenchUntitled.t(locale).to_owned()
            } else {
                name
            };
            let controls = controls.clone();
            let id_click = col_id.clone();
            list = list.child(
                menu_row(
                    ElementId::NamedInteger(
                        SharedString::new_static("explorer-pinned-add"),
                        ui::hash(&col_id),
                    ),
                    title,
                    Some(icons::COLLECTIONS.svg.as_bytes()),
                    MenuRowKind::Normal.enabled(writable),
                    palette,
                )
                .snapshot(
                    ui::snap_id!("desktop.explorer.pinned.add_option.{col_id}"),
                    Some(ui::snap_id!("desktop.explorer.menu")),
                )
                .when(writable, |row| {
                    row.on_click(move |_: &ClickEvent, window, app| {
                        app.stop_propagation();
                        window.focus(&controls.pinned_add_focus, app);
                        controls.pin_collection(&id_click, app);
                    })
                })
                .child(
                    svg()
                        .data(PLUS_ICON_SVG)
                        .size(px(MENU_ICON_SIZE))
                        .flex_shrink(0.0)
                        .text_color(palette.icon_primary),
                ),
            );
        }
    }

    if writable {
        list = list.child(menu_divider(palette)).child(
            menu_row(
                "desktop.explorer.pinned.new_collection",
                Key::ShellWorkbenchNewCollection.t(locale),
                Some(PLUS_ICON_SVG),
                MenuRowKind::Normal,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.explorer.pinned.new_collection"),
                Some(ui::snap_id!("desktop.explorer.menu")),
            )
            .on_click({
                let controls = controls.clone();
                move |_: &ClickEvent, _, app| {
                    app.stop_propagation();
                    controls.create_and_pin_collection(app);
                }
            }),
        );
    }

    let mut scroll = div()
        .flex()
        .flex_col()
        .w_full()
        .overflow_hidden()
        .child(vertical_scroll("desktop.explorer.pinned.add_scroll", list));
    scroll.style().max_size.height = Some(max_height.clamp(px(0.0), px(320.0)).into());

    let state = controls.state.clone();
    let state_escape = state.clone();
    let return_focus = controls.pinned_add_focus.clone();
    let mut menu = menu_surface_base("explorer-menu", theme)
        .snapshot(
            ui::snap_id!("desktop.explorer.menu"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .track_focus(&controls.pinned_menu_focus)
        .on_key_down(move |event, window, app| {
            if event.keystroke.key == "escape" {
                state_escape.update(app, |state, cx| {
                    state.popup = None;
                    cx.notify();
                });
                window.focus(&return_focus, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .w(px(224.0))
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(palette.text_primary)
        .child(scroll);
    menu.interactivity().on_mouse_down_out(move |_, _, app| {
        state.update(app, |state, cx| {
            state.popup = None;
            cx.notify();
        });
    });

    menu
}

#[cfg(test)]
mod tests {
    use crate::{DesktopAppState, views_extra::docs_explorer::tests::ExplorerShell};
    use ui::{Keystroke, PlatformInput};
    use ui_tokens::ThemeMode;

    #[test]
    fn escape_closes_add_pinned_menu_and_focuses_its_button() {
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03"),
        );
        shell.click("desktop.explorer.pinned.add");
        assert!(shell.contains("desktop.explorer.menu"));

        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.menu"));

        let keystroke = Keystroke::parse("enter").expect("Enter key");
        shell
            .window
            .dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }));
        shell
            .window
            .dispatch_input(PlatformInput::KeyUp(ui::KeyUpEvent { keystroke }));
        shell.window.request_frame();
        assert!(shell.contains("desktop.explorer.menu"));
    }

    #[test]
    fn pinned_collections_bar_pins_filters_edits_unpins_and_cleans_deleted() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let shell = ExplorerShell::open(1280, 800, state);

        assert!(shell.contains("desktop.explorer.pinned.all"));
        assert!(!shell.contains("desktop.explorer.pinned.item.col-rust-core"));

        // Pin `Rust Native Core` and `Design Whiteboards`.
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.add_option.col-rust-core");
        assert!(shell.contains("desktop.explorer.pinned.item.col-rust-core"));

        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.add_option.col-whiteboards");
        assert!(shell.contains("desktop.explorer.pinned.item.col-whiteboards"));

        // Activate `Design Whiteboards` -> filters docs to Edgeless whiteboard only.
        shell.click("desktop.explorer.pinned.item.col-whiteboards");
        assert!(shell.contains("desktop.list.doc.doc-board"));
        assert!(!shell.contains("desktop.list.doc.doc-sync"));
        assert!(shell.contains("desktop.explorer.pinned.edit"));

        // Edit button opens CollectionEditor for the active pinned collection. Escape keeps
        // it open, and Cancel closes it.
        shell.click("desktop.explorer.pinned.edit");
        assert!(shell.contains("desktop.collection_editor"));
        shell.key("escape");
        assert!(shell.contains("desktop.collection_editor"));
        shell.click("desktop.collection_editor.cancel");
        assert!(!shell.contains("desktop.collection_editor"));

        // Deleting the active pinned collection cleans it up automatically and returns to `All`.
        shell.update(|s, _, cx| {
            assert!(s.state.store.delete_collection("col-whiteboards"));
            cx.notify();
        });
        shell.window.request_frame();
        assert!(!shell.contains("desktop.explorer.pinned.item.col-whiteboards"));
        assert!(shell.contains("desktop.list.doc.doc-sync"));

        // Unpin `col-rust-core` via inline `×`.
        shell.click("desktop.explorer.pinned.item.col-rust-core");
        shell.click("desktop.explorer.pinned.remove.col-rust-core");
        assert!(!shell.contains("desktop.explorer.pinned.item.col-rust-core"));
    }

    #[test]
    fn add_pinned_menu_uses_0_27_5_metrics_and_scrolls_to_last_item_in_short_window() {
        let seed = || {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
            for i in 0..10 {
                state.store.create_collection(&format!("Collection {i}"));
            }
            state
        };
        let shell = ExplorerShell::open(1280, 800, seed());
        shell.click("desktop.explorer.pinned.add");
        let panel = shell.bounds("desktop.explorer.menu");
        let filter = shell.bounds("desktop.explorer.pinned.filter");
        let first = shell.bounds("desktop.explorer.pinned.add_option.col-rust-core");
        let second = shell.bounds("desktop.explorer.pinned.add_option.col-whiteboards");
        assert_eq!((filter.x - panel.x, filter.y - panel.y), (8.0, 8.0));
        assert_eq!(filter.height, 30.0);
        assert_eq!(first.height, 30.0);
        assert_eq!(second.y - first.bottom(), 4.0);

        // Short window: the menu clamps and scrolls to the last item (`New collection`).
        let short = ExplorerShell::open(900, 380, seed());
        short.click("desktop.explorer.pinned.add");
        let menu = short.bounds("desktop.explorer.menu");
        assert!(menu.bottom() <= 380.5, "menu exceeded viewport: {menu:?}");
        short.scroll(
            ui::point(
                ui::px(menu.x + menu.width / 2.0),
                ui::px(menu.y + menu.height / 2.0),
            ),
            -1200.0,
        );
        let new_col = short.bounds("desktop.explorer.pinned.new_collection");
        assert!(
            new_col.bottom() <= menu.bottom() + 0.5,
            "last item not scrolled into view: {new_col:?} vs {menu:?}"
        );
        short.click("desktop.explorer.pinned.new_collection");
        assert!(short.contains("desktop.collection_editor"));
    }
}

use affine_store::directory::DocMode;
use ui::{
    Div, ElementId, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};

use ui_tokens::{ThemeMode, icons};

use super::{Controls, DocAction, Menu, Popup, button, vertical_scroll};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, PEEK_ICON_SVG,
    STAR_FILLED_SVG, STAR_ICON_SVG, TRASH_ICON_SVG,
    doc_store::{ExplorerOrder, ExplorerRouteScope},
    split_view::DesktopRoute,
};

pub(super) fn render_menu(
    popup: &Popup,
    controls: &Controls,
    scope: ExplorerRouteScope,
    palette: DesktopPalette,
    (writable, can_split, favorite): (bool, bool, bool),
    tags: Vec<(String, String, u32)>,
    selected: Vec<String>,
    theme: ThemeMode,
    app: &ui::App,
) -> Stateful<Div> {
    let state = controls.state.clone();
    let mut menu = div()
        .id("desktop.explorer.menu")
        .snapshot("desktop.explorer.menu", Some("desktop.workbench"))
        .occlude()
        .flex()
        .flex_col()
        .w(px(192.0))
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_color(palette.text_primary)
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"));
    menu.interactivity().on_mouse_down_out(move |_, _, app| {
        state.update(app, |state, cx| {
            state.popup = None;
            cx.notify();
        });
    });
    let option = |label: SharedString, enabled| {
        let mut row = button(label.clone(), label, palette, enabled);
        row.style().justify_content = Some(ui::JustifyContent::FlexStart);
        row
    };
    let item =
        |id: &'static str, label: &'static str, icon: &'static [u8], enabled: bool| {
            let color = if id == "trash" && enabled {
                palette.danger
            } else if enabled {
                palette.text_primary
            } else {
                palette.text_muted
            };
            div()
                .id(id)
                .snapshot(
                    ui::snap_id!("desktop.explorer.menu.{id}"),
                    Some("desktop.explorer.menu"),
                )
                .snapshot_text(label)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .gap(px(8.0))
                .h(px(32.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .text_size(px(14.0))
                .text_color(color)
                .map(|row| {
                    if enabled {
                        row.tab_stop(true)
                            .cursor_pointer()
                            .hover(move |style| style.bg(palette.hover_color))
                    } else {
                        row.opacity(0.55)
                    }
                })
                .child(svg().data(icon).size(px(20.0)).flex_shrink(0.0).text_color(
                    if id == "trash" {
                        color
                    } else {
                        palette.text_secondary
                    },
                ))
                .child(div().min_w_0().truncate().child(label))
        };
    let separator = || {
        div()
            .h(px(1.0))
            .my(px(4.0))
            .flex_shrink(0.0)
            .bg(palette.border)
    };
    match &popup.menu {
        Menu::Order => {
            for (label, order) in [
                ("Updated", ExplorerOrder::Updated),
                ("Created", ExplorerOrder::Created),
                ("Title", ExplorerOrder::Title),
            ] {
                for (direction, ascending) in [("ascending", true), ("descending", false)] {
                    let controls_for_click = controls.clone();
                    let state_for_click = controls.state.clone();
                    menu = menu.child(
                        option(format!("{label} {direction}").into(), true).on_click(
                            move |_, window, app| {
                                app.stop_propagation();
                                window.focus(&controls_for_click.focus, app);
                                controls_for_click.update_display_prefs(scope, app, move |p| {
                                    p.order = order;
                                    p.ascending = ascending;
                                });
                                state_for_click.update(app, |state, cx| {
                                    state.popup = None;
                                    cx.notify();
                                });
                            },
                        ),
                    );
                }
            }
        }
        Menu::Filter => {
            for (label, filter) in [
                ("All", None),
                ("Page", Some(DocMode::Page)),
                ("Edgeless", Some(DocMode::Edgeless)),
            ] {
                menu = menu.child(option(label.into(), true).on_click(controls.change(
                    move |state, _| {
                        state.filter = filter;
                        state.popup = None;
                    },
                )));
            }
        }
        Menu::Row(id) => {
            let one = || vec![id.clone()];
            let (favorite_label, favorite_icon) = if favorite {
                ("Remove from favourites", STAR_FILLED_SVG)
            } else {
                ("Add to favourites", STAR_ICON_SVG)
            };
            menu = menu
                .w(px(240.0))
                .child(
                    item("favorite", favorite_label, favorite_icon, writable)
                        .when(writable, |row| {
                            row.on_click(controls.doc_action(one(), DocAction::Favorite))
                        }),
                )
                .child(
                    item(
                        "new_tab",
                        "Open in new tab",
                        icons::OPEN_IN_NEW.svg.as_bytes(),
                        true,
                    )
                    .on_click(controls.doc_action(one(), DocAction::NewTab)),
                )
                .when(can_split, |menu| {
                    menu.child(
                        item(
                            "split",
                            "Open in split view",
                            icons::SPLIT_VIEW.svg.as_bytes(),
                            true,
                        )
                        .on_click(controls.doc_action(one(), DocAction::Split)),
                    )
                })
                .child(
                    item("peek", "Open in center peek", PEEK_ICON_SVG, true)
                        .on_click(controls.doc_action(one(), DocAction::Peek)),
                )
                .child(
                    item(
                        "duplicate",
                        "Duplicate",
                        icons::DUPLICATE.svg.as_bytes(),
                        writable,
                    )
                    .when(writable, |row| {
                        row.on_click(controls.doc_action(one(), DocAction::Duplicate))
                    }),
                )
                .child(separator())
                .child(
                    item("trash", "Move to trash", TRASH_ICON_SVG, writable)
                        .when(writable, |row| row.on_click(controls.trash(one()))),
                );
        }
        Menu::NewDoc => {
            menu = menu
                .child(
                    item("new_page", "Page", DOC_ICON_SVG, true)
                        .on_click(controls.new_doc(Some(DocMode::Page))),
                )
                .child(
                    item("new_edgeless", "Edgeless", EDGELESS_ICON_SVG, true)
                        .on_click(controls.new_doc(Some(DocMode::Edgeless))),
                );
        }
        Menu::TagSwitch(current, search) => {
            let query = search.read(app);
            let tags: Vec<_> = tags
                .into_iter()
                .filter(|(_, label, _)| query.matches(label))
                .collect();
            let empty = tags.is_empty();
            menu.style().max_size.height = Some(px(400.0).into());
            menu =
                menu.w(px(240.0))
                    .p(px(0.0))
                    .child(div().px(px(4.0)).pt(px(4.0)).child(search.clone()))
                    .child(div().h(px(1.0)).mt(px(2.0)).bg(palette.border))
                    .when(empty, |menu| {
                        menu.child(
                            div()
                                .snapshot(
                                    "desktop.explorer.tag_switch.empty",
                                    Some("desktop.explorer.menu"),
                                )
                                .snapshot_text("Found 0 results")
                                .px(px(12.0))
                                .py(px(8.0))
                                .text_size(px(14.0))
                                .text_color(palette.text_secondary)
                                .child("Found 0 results"),
                        )
                    })
                    .child(vertical_scroll(
                        "desktop.explorer.tag_switcher",
                        div().flex().flex_col().gap(px(2.0)).p(px(4.0)).children(
                            tags.into_iter().map(|(tag, label, color)| {
                                let checked = tag == *current;
                                let mut row = div()
                                    .id(ElementId::NamedInteger(
                                        SharedString::new_static("explorer-tag-switch"),
                                        ui::hash(&tag),
                                    ))
                                    .snapshot(
                                        ui::snap_id!("desktop.explorer.tag_switch.{tag}"),
                                        Some("desktop.explorer.menu"),
                                    )
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .h(px(32.0))
                                    .px(px(4.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .text_size(px(14.0))
                                    .hover(move |style| style.bg(palette.hover_color))
                                    .child(
                                        div()
                                            .w(px(18.0))
                                            .flex()
                                            .flex_shrink(0.0)
                                            .justify_center()
                                            .child(
                                                div()
                                                    .size(px(7.0))
                                                    .rounded(px(3.5))
                                                    .bg(ui::rgb(color & 0x00ff_ffff)),
                                            ),
                                    )
                                    .child(div().flex_1().min_w_0().truncate().child(label))
                                    .when(checked, |row| {
                                        row.child(
                                            svg()
                                                .data(icons::DONE.svg.as_bytes())
                                                .size(px(20.0))
                                                .flex_shrink(0.0)
                                                .text_color(palette.accent),
                                        )
                                    });
                                if !checked {
                                    row = row
                                        .on_click(controls.navigate(DesktopRoute::Tag(tag), None));
                                } else {
                                    row = row
                                        .on_click(controls.change(|state, _| state.popup = None));
                                }
                                row
                            }),
                        ),
                    ));
        }
        Menu::Tag => {
            if tags.is_empty() {
                menu = menu.child(option("No workspace tags".into(), false));
            } else {
                menu.style().max_size.height = Some(px(224.0).into());
                menu = menu.child(vertical_scroll(
                    "desktop.explorer.tag_picker",
                    div()
                        .flex()
                        .flex_col()
                        .children(tags.into_iter().map(|(tag, label, _)| {
                            let mut row = button(
                                ElementId::NamedInteger(
                                    SharedString::new_static("explorer-tag-option"),
                                    ui::hash(&tag),
                                ),
                                label,
                                palette,
                                writable,
                            );
                            row.style().justify_content = Some(ui::JustifyContent::FlexStart);
                            row.w_full().when(writable, |button| {
                                button.on_click(
                                    controls.doc_action(selected.clone(), DocAction::Tag(tag)),
                                )
                            })
                        })),
                ));
            }
        }
        Menu::Display | Menu::AddPinnedCollection => {}
    }
    menu
}

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, App, AppContext as _, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;
use ui_tokens::{Rgba, ThemeMode, icons};

use super::{
    Controls, Destination, Menu, Popup, collection_create,
    overview::{OverviewRow, RowAction, dot, glyph, row_action},
    popup_anchor::MenuPlacement,
    text_field::TextField,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    doc_store::DesktopDocStore,
    theme_color, theme_tokens_for,
    views_extra::{button, button_with_fill, selection_icon},
    widgets::menu_item::{MenuRowStyle, menu_row, menu_surface},
};

pub(super) use affine_client::domain::tag_color::DEFAULT_TAG_COLORS as COLORS;
pub(super) const ROOT: &str = "desktop.workbench";

pub(super) fn table_header(
    controls: &Controls,
    rows: &Rc<[OverviewRow]>,
    (selecting, count): (bool, usize),
    palette: DesktopPalette,
    locale: Locale,
    writable: bool,
    app: &App,
) -> Div {
    let rows = rows.clone();
    let full = count == rows.len();
    let select_id = "desktop.explorer.overview.select_all";
    let sort_id = "desktop.explorer.overview.sort";
    let index = usize::from(controls.destination(app) == Destination::Tags);
    let sort = controls.state.read(app).navigation_list.sort[index];
    let mark = if selecting {
        if !full && count > 0 {
            div()
                .size(px(14.))
                .rounded(px(3.))
                .bg(palette.accent)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(8.)).h(px(2.)).bg(palette.bg_elevated))
                .into_any_element()
        } else {
            selection_icon(full, palette).into_any_element()
        }
    } else {
        glyph(icons::MULTI_SELECT, 16., palette.text_secondary).into_any_element()
    };
    div()
        .flex()
        .items_center()
        .h(px(30.))
        .gap(px(4.))
        .px(px(6.))
        .border_b_1()
        .border_color(palette.border)
        .child(
            div()
                .id(select_id)
                .snapshot(
                    ui::snap_id!("desktop.explorer.overview.select_all"),
                    Some(ui::snap_id!("{ROOT}")),
                )
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .child(mark)
                .when(writable, |b| {
                    b.tab_stop(true)
                        .cursor_pointer()
                        .on_click(controls.change(move |s, _| {
                            if s.selecting {
                                s.selected.replace(if full {
                                    Default::default()
                                } else {
                                    rows.iter().map(|row| row.id.to_string()).collect()
                                });
                            }
                            s.selecting = true;
                        }))
                }),
        )
        .child(
            button(sort_id, Key::ShellWorkbenchTitle.t(locale), palette, true)
                .snapshot(
                    ui::snap_id!("desktop.explorer.overview.sort"),
                    Some(ui::snap_id!("{ROOT}")),
                )
                .gap(px(4.))
                .children(sort.map(|asc| {
                    glyph(
                        if asc {
                            icons::SORT_UP
                        } else {
                            icons::SORT_DOWN
                        },
                        16.,
                        palette.text_secondary,
                    )
                }))
                .on_click(controls.change(move |s, _| {
                    let sort = &mut s.navigation_list.sort[index];
                    *sort = Some(!sort.unwrap_or(false));
                })),
        )
}

pub(super) fn render_popup(
    popup: &Popup,
    controls: &Controls,
    (palette, theme, writable, split): (DesktopPalette, ThemeMode, bool, bool),
    app: &App,
) -> AnyElement {
    let language = &controls.shell.read(app).state.display_language;
    let locale = Locale::parse(language);
    let mut menu = menu_surface("desktop.explorer.overview.menu", theme, palette);
    match &popup.menu {
        Menu::Tag => {
            menu = menu.flex_row().children(COLORS.map(|color| {
                let id = ui::snap_id!("desktop.explorer.overview.color.{color}");
                div()
                    .id(("overview-palette-color", ui::hash(&color)))
                    .snapshot(id, Some(ui::snap_id!("{ROOT}")))
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .child(dot(
                        DesktopDocStore::resolve_tag_dot_color(color, theme),
                        14.,
                    ))
                    .on_click({
                        let state = controls.state.clone();
                        move |_, window, app| {
                            app.stop_propagation();
                            let field = state.update(app, |s, cx| {
                                s.popup = None;
                                cx.notify();
                                let editor = s.navigation_list.editor.as_mut()?;
                                color.clone_into(&mut editor.color);
                                editor.color_changed = true;
                                Some(editor.field.clone())
                            });
                            if let Some(field) = field {
                                let focus = field.read(app).focus.clone();
                                window.focus(&focus, app);
                            }
                        }
                    })
            }));
        }
        Menu::Row(id) => {
            let destination = controls.destination(app);
            let collection = destination == Destination::Collections;
            let favorite = controls.shell.read(app).state.store.is_favorite(
                &affine_store::workspace_db::FavoriteRef::new(
                    super::cache::favorite_kind(destination),
                    id.as_ref(),
                ),
            );
            let (favorite_label, favorite_icon, favorite_color) = if favorite {
                (
                    Key::ShellWorkbenchRemoveFromFavourites.t(locale),
                    icons::FAVORITED,
                    palette.accent,
                )
            } else {
                (
                    Key::ShellWorkbenchAddToFavourites.t(locale),
                    icons::FAVORITE,
                    palette.text_secondary,
                )
            };
            let entry = |(key, snapshot): (&'static str, ui::SnapshotId),
                         label: &'static str,
                         icon: icons::IconDef,
                         icon_color: ui::Hsla,
                         enable: bool,
                         action: RowAction| {
                let mut style = MenuRowStyle::new(28., 8., 4., 8., 13., 16., palette)
                    .colors(palette.text_primary, icon_color);
                if !enable {
                    style = style.colors(palette.text_muted, palette.text_muted);
                }
                let danger = matches!(action, RowAction::Delete);
                menu_row(
                    key,
                    key,
                    label,
                    icon.svg.as_bytes(),
                    style,
                    enable,
                    danger,
                    palette,
                )
                .snapshot(snapshot, Some(ui::snap_id!("{ROOT}")))
                .snapshot_text(label)
                .when(enable, |b| {
                    b.tab_stop(true).on_click(row_action(controls, id, action))
                })
            };
            menu = menu
                .w(px(220.))
                .when(collection, |menu| {
                    let new = "desktop.explorer.overview.menu.new_page";
                    menu.child(entry(
                        (
                            "desktop.explorer.overview.menu.favorite",
                            ui::snap_id!("desktop.explorer.overview.menu.favorite"),
                        ),
                        favorite_label,
                        favorite_icon,
                        favorite_color,
                        writable,
                        RowAction::Favorite,
                    ))
                    .when(writable, |menu| {
                        menu.child(
                            collection_create::add_doc_button(
                                new,
                                ui::snap_id!("{new}"),
                                controls,
                                id,
                                palette,
                            )
                            .snapshot_text(Key::ShellWorkbenchCollectionNewPage.t(locale))
                            .h(px(28.))
                            .w_full()
                            .px(px(8.))
                            .map(|mut item| {
                                item.style().justify_content = Some(ui::JustifyContent::FlexStart);
                                item
                            })
                            .gap(px(8.))
                            .text_size(px(13.))
                            .text_color(palette.text_primary)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(Key::ShellWorkbenchCollectionNewPage.t(locale)),
                            ),
                        )
                    })
                    .child(entry(
                        (
                            "desktop.explorer.overview.menu.tab",
                            ui::snap_id!("desktop.explorer.overview.menu.tab"),
                        ),
                        Key::ShellWorkbenchOpenInNewTab.t(locale),
                        icons::OPEN_IN_NEW,
                        palette.text_secondary,
                        true,
                        RowAction::Tab,
                    ))
                    .when(split, |menu| {
                        menu.child(entry(
                            (
                                "desktop.explorer.overview.menu.split",
                                ui::snap_id!("desktop.explorer.overview.menu.split"),
                            ),
                            Key::ShellWorkbenchOpenInSplitView.t(locale),
                            icons::SPLIT_VIEW,
                            palette.text_secondary,
                            true,
                            RowAction::Split,
                        ))
                    })
                })
                .child(entry(
                    (
                        "desktop.explorer.overview.menu.delete",
                        ui::snap_id!("desktop.explorer.overview.menu.delete"),
                    ),
                    Key::ShellWorkbenchDelete.t(locale),
                    icons::DELETE,
                    palette.text_secondary,
                    writable,
                    RowAction::Delete,
                ));
        }
        _ => {}
    }
    popup
        .anchor
        .clone()
        .place(menu, MenuPlacement::End, &controls.state)
        .into_any_element()
}

pub(super) struct NameEditor {
    pub(super) id: Option<SharedString>,
    pub(super) field: Entity<TextField>,
    pub(super) name: String,
    pub(super) color: String,
    color_changed: bool,
}

pub(super) fn close_editor(controls: &Controls, window: &mut Window, app: &mut App) {
    controls.state.update(app, |state, cx| {
        state.popup = None;
        state.navigation_list.editor = None;
        cx.notify();
    });
    window.focus(&controls.focus, app);
}

pub(super) fn duplicate_tag(store: &DesktopDocStore, id: Option<&str>, name: &str) -> bool {
    store.views().tags.iter().any(|tag| {
        let tag = &tag.definition;
        Some(tag.id.as_str()) != id && tag.name == name
    })
}

pub(super) fn begin_name(
    controls: &Controls,
    id: Option<SharedString>,
    window: &mut Window,
    app: &mut App,
) {
    let destination = controls.destination(app);
    let (readonly, pane_index, focus_existing) = {
        let shell = controls.shell.read(app);
        let existing = (destination == Destination::Tags && id.is_none())
            .then(|| controls.state.read(app).navigation_list.editor.as_ref())
            .flatten()
            .filter(|editor| editor.id.is_none())
            .map(|editor| editor.field.read(app).focus.clone());
        (
            shell.is_workspace_readonly(),
            controls.location.pane_index(shell),
            existing,
        )
    };
    if readonly || pane_index.is_none() {
        return;
    }
    if destination == Destination::Collections {
        let collection_id = id.map(|value| value.to_string());
        controls.shell.update(app, |shell, cx| {
            shell.open_collection_prompt(collection_id, pane_index, window, cx);
        });
        return;
    }
    if let Some(focus) = focus_existing {
        window.focus(&focus, app);
        return;
    }
    let shell = controls.shell.read(app);
    let store = &shell.state.store;
    let mut color = store.next_default_tag_color().to_owned();
    let name = match id.as_deref() {
        Some(id) => store.views().tag(id).map(|row| {
            color.clone_from(&row.definition.color);
            row.definition.name.clone()
        }),
        None => Some(String::new()),
    };
    let Some(name) = name else {
        return;
    };
    let state = controls.state.clone();
    let creating = id.is_none();
    let language = &shell.state.display_language;
    let placeholder = Key::ShellWorkbenchTagNamePlaceholder.t(Locale::parse(language));
    let weak = state.downgrade();
    let field = app.new(|cx| {
        TextField::new(
            cx.focus_handle(),
            controls.shell.clone(),
            ("desktop.explorer.overview.name".into(), ROOT),
            placeholder,
            name.clone(),
            move |text, app| {
                if let Some(state) = weak.upgrade() {
                    state.update(app, |state, cx| {
                        if let Some(editor) = state.navigation_list.editor.as_mut() {
                            text.clone_into(&mut editor.name);
                            cx.notify();
                        }
                    });
                }
            },
        )
        .plain(12.)
        .box_metrics(26., if creating { 12. } else { 8. })
    });
    let focus = field.read(app).focus.clone();
    state.update(app, |state, cx| {
        state.popup = None;
        state.navigation_list.editor = Some(NameEditor {
            id,
            field,
            name,
            color,
            color_changed: false,
        });
        cx.notify();
    });
    window.focus(&focus, app);
}

pub(super) fn save_name(controls: &Controls, window: &mut Window, app: &mut App) {
    let Some(editor) = &controls.state.read(app).navigation_list.editor else {
        return;
    };
    let (id, name, color, color_changed) = (
        editor.id.clone(),
        editor.name.trim().to_owned(),
        editor.color.clone(),
        editor.color_changed,
    );
    if name.is_empty() {
        return;
    }
    let done = controls.shell.update(app, |shell, cx| {
        if controls.location.pane_index(shell).is_none() || shell.is_workspace_readonly() {
            return false;
        }
        let store = &mut shell.state.store;
        if duplicate_tag(store, id.as_deref(), &name) {
            return false;
        }
        let done = match id.as_deref() {
            Some(id) => store.edit_tag(id, &name, color_changed.then_some(color.as_str())),
            None => store.create_tag_with_color(&name, &color).is_some(),
        };
        if done {
            shell.flush_persistence();
            let key = if id.is_some() {
                Key::ShellToastTagUpdated
            } else {
                Key::ShellToastTagCreated
            };
            shell.show_line_toast(key.t(shell.state.locale()), cx);
        }
        done
    });
    if done {
        close_editor(controls, window, app);
    }
}

pub(super) fn name_fields(
    controls: &Controls,
    editor: &NameEditor,
    palette: DesktopPalette,
    theme: ThemeMode,
    writable: bool,
    locale: Locale,
    window: Option<&Window>,
    app: &App,
) -> Stateful<Div> {
    let creating = editor.id.is_none();
    let duplicate = duplicate_tag(
        &controls.shell.read(app).state.store,
        editor.id.as_deref(),
        editor.name.trim(),
    );
    let valid = writable && !editor.name.trim().is_empty() && !duplicate;
    let (cancel, submit, keys) = (controls.clone(), controls.clone(), controls.clone());
    let (field_focus, composing) = {
        let field = editor.field.read(app);
        (field.focus.clone(), field.composing())
    };
    let field_for_palette = field_focus.clone();
    let palette_state = controls.state.clone();
    let tokens = theme_tokens_for(theme);
    let surface_base = if creating {
        palette.bg_surface
    } else {
        palette.bg_canvas
    };
    let black_border = theme_color(
        tokens,
        "--affine-v2-layer-insideBorder-blackBorder",
        Rgba::new(0, 0, 0, 26),
    );
    let primary_border = theme_color(
        tokens,
        "--affine-v2-layer-insideBorder-primaryBorder",
        Rgba::new(30, 150, 235, 255),
    );
    let secondary_bg = surface_base.blend(theme_color(
        tokens,
        "--affine-v2-button-secondary",
        Rgba::new(255, 255, 255, 255),
    ));
    let input_bg = surface_base.blend(theme_color(
        tokens,
        "--affine-v2-input-background",
        Rgba::new(255, 255, 255, 255),
    ));
    let primary_bg = surface_base.blend(theme_color(
        tokens,
        "--affine-v2-button-primary",
        Rgba::new(30, 150, 235, 255),
    ));

    let color = div()
        .id("desktop.explorer.overview.palette")
        .snapshot(
            ui::snap_id!("desktop.explorer.overview.palette"),
            Some(ui::snap_id!("{ROOT}")),
        )
        .h(px(28.))
        .when(creating, |b| {
            b.w(px(30.))
                .mr(px(4.))
                .rounded(px(8.))
                .border_1()
                .border_color(black_border)
                .bg(secondary_bg)
        })
        .when(!creating, |b| b.w(px(28.)))
        .flex()
        .flex_shrink(0.)
        .items_center()
        .justify_center()
        .child(dot(
            DesktopDocStore::resolve_tag_dot_color(&editor.color, theme),
            if creating { 8. } else { 14. },
        ))
        .when(writable, |b| {
            controls
                .track_popup_button(b.tab_stop(true).cursor_pointer(), &Menu::Tag, app)
                .hover(move |s| s.bg(secondary_bg.blend(palette.hover_overlay)))
                .on_click(move |event, window, app| {
                    app.stop_propagation();
                    window.focus(&field_for_palette, app);
                    palette_state.update(app, |state, cx| {
                        state.open_popup(Menu::Tag, event, true);
                        cx.notify();
                    });
                })
        });
    let input_border = if duplicate {
        palette.danger
    } else if window.is_some_and(|w| field_focus.is_focused(w)) {
        primary_border
    } else {
        black_border
    };
    let cancel_button = button(
        "desktop.explorer.overview.cancel",
        Key::ShellWorkbenchCancel.t(locale),
        palette,
        true,
    )
    .snapshot(
        ui::snap_id!("desktop.explorer.overview.cancel"),
        Some(ui::snap_id!("{ROOT}")),
    )
    .when(creating, |b| {
        b.h(px(28.))
            .px(px(12.))
            .mr(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(black_border)
            .bg(secondary_bg)
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
    })
    .on_click(move |_, window, app| close_editor(&cancel, window, app));
    let submit_label = if creating {
        Key::ShellWorkbenchCreate.t(locale)
    } else {
        Key::ShellWorkbenchSave.t(locale)
    };
    let submit_button = button_with_fill(
        "desktop.explorer.overview.save",
        submit_label,
        palette,
        valid,
        Some(primary_bg),
    )
    .snapshot(
        ui::snap_id!("desktop.explorer.overview.save"),
        Some(ui::snap_id!("{ROOT}")),
    )
    .when(creating, |b| {
        b.h(px(28.))
            .px(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(if valid { primary_border } else { black_border })
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
    })
    .when(valid, |b| {
        b.on_click(move |_, window, app| save_name(&submit, window, app))
    });

    div()
        .id("desktop.explorer.overview.form")
        .flex()
        .items_center()
        .when(!creating, |form| form.gap(px(8.)))
        .min_w_0()
        .on_click(|_, _, app| app.stop_propagation())
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            match event.keystroke.key.as_str() {
                "escape" if !event.is_held && !composing => {
                    let palette_open = keys.state.update(app, |state, cx| {
                        if !state
                            .popup
                            .as_ref()
                            .is_some_and(|popup| popup.menu == Menu::Tag)
                        {
                            return false;
                        }
                        state.popup = None;
                        cx.notify();
                        true
                    });
                    if palette_open {
                        window.focus(&field_focus, app);
                    } else {
                        close_editor(&keys, window, app);
                    }
                }
                "escape" => {}
                "enter" if !event.is_held && valid && !composing => {
                    save_name(&keys, window, app);
                }
                "enter" => {}
                _ => return,
            }
            app.stop_propagation();
            window.prevent_default();
        })
        .child(color)
        .child(
            div()
                .when(creating, |input| {
                    input.flex_1().h(px(28.)).mr(px(20.)).bg(input_bg)
                })
                .when(!creating, |input| input.w(px(168.)))
                .min_w_0()
                .rounded(px(8.))
                .border_1()
                .border_color(input_border)
                .child(editor.field.clone()),
        )
        .child(cancel_button)
        .child(submit_button)
}

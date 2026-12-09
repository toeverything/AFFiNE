use std::rc::Rc;

use ui::{
    AnyElement, App, AppContext as _, Div, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder as _, px,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    Controls, Destination, Menu, Popup, collection_create,
    overview::{OverviewRow, RowAction, dot, glyph, icon_button, request_delete, row_action},
    overview_color,
    popup_anchor::MenuPlacement,
    text_field::TextField,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    confirm_modal::{ConfirmAction, float_confirm},
    doc_store::DesktopDocStore,
    i18n::{self, Locale, WorkbenchStrings},
    split_view::DesktopRoute,
    views_extra::{button, button_with_fill, register_explorer_modal, selection_icon},
    widgets::single_line_input::SingleLineHost,
};

pub(super) const ROOT: &str = "desktop.workbench";
pub(super) const DIALOG: &str = "desktop.explorer.overview.dialog";
pub(super) const COLORS: [&str; 9] = [
    "var(--affine-palette-line-red)",
    "var(--affine-palette-line-magenta)",
    "var(--affine-palette-line-orange)",
    "var(--affine-palette-line-yellow)",
    "var(--affine-palette-line-green)",
    "var(--affine-palette-line-teal)",
    "var(--affine-palette-line-blue)",
    "var(--affine-palette-line-purple)",
    "var(--affine-palette-line-grey)",
];

pub(super) fn table_header(
    controls: &Controls,
    rows: &Rc<[OverviewRow]>,
    (selecting, count): (bool, usize),
    palette: DesktopPalette,
    t: &WorkbenchStrings,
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
                .snapshot(select_id, Some(ROOT))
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
            button(sort_id, t.title, palette, true)
                .snapshot(sort_id, Some(ROOT))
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
    let t = i18n::workbench(language);
    let mut menu = div()
        .id("desktop.explorer.overview.menu")
        .occlude()
        .flex()
        .flex_col()
        .p(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"));
    match &popup.menu {
        Menu::Tag => {
            menu = menu.flex_row().children(COLORS.map(|color| {
                let id = ui::snap_id!("desktop.explorer.overview.color.{color}");
                div()
                    .id(("overview-palette-color", ui::hash(&color)))
                    .snapshot(id, Some(ROOT))
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .child(dot(overview_color(color, theme), 14.))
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
                (t.remove_from_favourites, icons::FAVORITED, palette.accent)
            } else {
                (t.add_to_favourites, icons::FAVORITE, palette.text_secondary)
            };
            let entry = |key: &'static str,
                         label: &'static str,
                         icon: icons::IconDef,
                         icon_color: ui::Hsla,
                         enable: bool,
                         danger: bool,
                         action: RowAction| {
                let text_color = if enable {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                let glyph_color = if enable {
                    icon_color
                } else {
                    palette.text_muted
                };
                div()
                    .id(key)
                    .snapshot(key, Some(ROOT))
                    .snapshot_text(label)
                    .flex()
                    .flex_shrink(0.)
                    .items_center()
                    .h(px(28.))
                    .w_full()
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(text_color)
                    .when(danger && enable, |b| b.group(key))
                    .when(enable, |b| {
                        b.tab_stop(true)
                            .cursor_pointer()
                            .hover(move |s| {
                                if danger {
                                    s.bg(palette.danger_soft).text_color(palette.danger)
                                } else {
                                    s.bg(palette.hover_color)
                                }
                            })
                            .on_click(row_action(controls, id, action))
                    })
                    .when(!enable, |b| b.opacity(0.55))
                    .child(glyph(icon, 16., glyph_color).when(danger && enable, |g| {
                        g.group_hover(key, move |s| s.text_color(palette.danger))
                    }))
                    .child(div().min_w_0().truncate().child(label))
            };
            menu = menu
                .w(px(220.))
                .when(collection, |menu| {
                    let new = "desktop.explorer.overview.menu.new_page";
                    menu.child(entry(
                        "desktop.explorer.overview.menu.favorite",
                        favorite_label,
                        favorite_icon,
                        favorite_color,
                        writable,
                        false,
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
                            .snapshot_text(t.collection_new_page)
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
                            .child(div().min_w_0().truncate().child(t.collection_new_page)),
                        )
                    })
                    .child(entry(
                        "desktop.explorer.overview.menu.tab",
                        t.open_in_new_tab,
                        icons::OPEN_IN_NEW,
                        palette.text_secondary,
                        true,
                        false,
                        RowAction::Tab,
                    ))
                    .when(split, |menu| {
                        menu.child(entry(
                            "desktop.explorer.overview.menu.split",
                            t.open_in_split_view,
                            icons::SPLIT_VIEW,
                            palette.text_secondary,
                            true,
                            false,
                            RowAction::Split,
                        ))
                    })
                })
                .child(entry(
                    "desktop.explorer.overview.menu.delete",
                    t.delete,
                    icons::DELETE,
                    palette.text_secondary,
                    writable,
                    true,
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

pub(super) fn overview_selection_bar(
    controls: &Controls,
    rows: Rc<[OverviewRow]>,
    count: usize,
    palette: DesktopPalette,
    language: &str,
) -> Div {
    let close = "desktop.explorer.overview.selection.close";
    let delete = "desktop.explorer.overview.selection.delete";
    let controls_delete = controls.clone();
    div()
        .absolute()
        .bottom(px(20.))
        .left_0()
        .right(px(0.))
        .flex()
        .justify_center()
        .child(
            div()
                .id("desktop.explorer.overview.selection")
                .snapshot("desktop.explorer.overview.selection", Some(ROOT))
                .flex()
                .items_center()
                .gap(px(8.))
                .p(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_elevated)
                .occlude()
                .child(
                    div()
                        .px(px(6.))
                        .child(i18n::n_selected(Locale::parse(language), count)),
                )
                .child(
                    icon_button(close, icons::CLOSE, palette, true)
                        .snapshot(close, Some(ROOT))
                        .on_click(controls.change(|s, _| s.leave_selection())),
                )
                .child(div().w(px(1.)).h(px(16.)).bg(palette.border))
                .child(
                    icon_button(delete, icons::DELETE, palette, count > 0)
                        .snapshot(delete, Some(ROOT))
                        .when(count > 0, |b| {
                            b.on_click(move |_, window, app| {
                                let ids = rows
                                    .iter()
                                    .filter(|row| row.selected)
                                    .map(|row| row.id.to_string())
                                    .collect();
                                request_delete(&controls_delete, ids, window, app);
                            })
                        }),
                ),
        )
}

pub(super) struct NameEditor {
    pub(super) id: Option<SharedString>,
    pub(super) field: Entity<TextField>,
    pub(super) name: String,
    pub(super) color: String,
    color_changed: bool,
    modal_focus: Option<ModalFocus>,
}

struct ModalFocus {
    layer: FocusHandle,
    cancel: FocusHandle,
    save: FocusHandle,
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
    let shell = controls.shell.read(app);
    if shell.is_workspace_readonly() || controls.location.pane_index(shell).is_none() {
        return;
    }
    let store = &shell.state.store;
    let collections = destination == Destination::Collections;
    let mut color = COLORS[6].to_owned();
    let name = match id.as_deref() {
        Some(id) if collections => store.collection_record(id).map(|row| row.name),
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
    let language = &shell.state.display_language;
    let placeholder = if collections {
        i18n::filters(language).collection_name_placeholder
    } else {
        i18n::tag_singular(Locale::parse(language))
    };
    let weak = state.downgrade();
    let field = app.new(|cx| {
        TextField::new(
            cx.focus_handle(),
            controls.shell.clone(),
            ("desktop.explorer.overview.name".into(), DIALOG),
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
        .plain(14.)
    });
    let focus = field.read(app).focus.clone();
    let modal_focus = collections.then(|| ModalFocus {
        layer: app.focus_handle(),
        cancel: app.focus_handle(),
        save: app.focus_handle(),
    });
    state.update(app, |state, cx| {
        state.popup = None;
        state.navigation_list.editor = Some(NameEditor {
            id,
            field,
            name,
            color,
            color_changed: false,
            modal_focus,
        });
        cx.notify();
    });
    if collections {
        let (weak, location) = (state.downgrade(), controls.location.clone());
        register_explorer_modal(
            &controls.shell,
            state.entity_id(),
            move |shell, app| {
                weak.upgrade()?.read(app).navigation_list.editor.as_ref()?;
                Some(location.pane_index(shell).is_some())
            },
            app,
        );
    }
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
    let collections = controls.destination(app) == Destination::Collections;
    if name.is_empty() {
        return;
    }
    let done = controls.shell.update(app, |shell, cx| {
        let Some(index) = controls.location.pane_index(shell) else {
            return false;
        };
        if shell.is_workspace_readonly() {
            return false;
        }
        let store = &mut shell.state.store;
        let done = if collections {
            match id.as_deref() {
                Some(id) => {
                    store
                        .collection_record(id)
                        .is_some_and(|row| row.name == name)
                        || store.rename_collection(id, &name)
                }
                None => {
                    let Some(id) = store.create_collection_returning_id(&name) else {
                        return false;
                    };
                    shell.state.split.focus_pane(index);
                    shell
                        .state
                        .navigate_active_pane(DesktopRoute::Collection(id));
                    true
                }
            }
        } else {
            if duplicate_tag(store, id.as_deref(), &name) {
                return false;
            }
            match id.as_deref() {
                Some(id) => store.edit_tag(id, &name, color_changed.then_some(color.as_str())),
                None => store.create_tag_with_color(&name, &color).is_some(),
            }
        };
        if done {
            shell.flush_persistence();
            cx.notify();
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
    t: &WorkbenchStrings,
    app: &App,
) -> Stateful<Div> {
    let tags = controls.destination(app) == Destination::Tags;
    let duplicate = tags
        && duplicate_tag(
            &controls.shell.read(app).state.store,
            editor.id.as_deref(),
            editor.name.trim(),
        );
    let valid = writable && !editor.name.trim().is_empty() && !duplicate;
    let (cancel, submit, keys) = (controls.clone(), controls.clone(), controls.clone());
    let field_focus = editor.field.read(app).focus.clone();
    let field_for_palette = field_focus.clone();
    let palette_state = controls.state.clone();
    let color = div()
        .id("desktop.explorer.overview.palette")
        .snapshot("desktop.explorer.overview.palette", Some(ROOT))
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .child(dot(overview_color(&editor.color, theme), 14.))
        .when(writable, |b| {
            controls
                .track_popup_button(b.tab_stop(true).cursor_pointer(), &Menu::Tag, app)
                .on_click(move |event, window, app| {
                    app.stop_propagation();
                    window.focus(&field_for_palette, app);
                    palette_state.update(app, |state, cx| {
                        state.open_popup(Menu::Tag, event, true);
                        cx.notify();
                    });
                })
        });
    div()
        .id("desktop.explorer.overview.form")
        .flex()
        .items_center()
        .gap(px(8.))
        .min_w_0()
        .on_click(|_, _, app| app.stop_propagation())
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            match event.keystroke.key.as_str() {
                "escape" if !event.is_held => {
                    let palette_open = tags
                        && keys.state.update(app, |state, cx| {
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
                "enter" if !tags && !field_focus.is_focused(window) => return,
                "enter" if !event.is_held && valid => save_name(&keys, window, app),
                "enter" => {}
                _ => return,
            }
            app.stop_propagation();
            window.prevent_default();
        })
        .when(tags, |form| form.child(color))
        .child(
            div()
                .w(px(168.))
                .min_w_0()
                .rounded(px(6.))
                .border_1()
                .border_color(if duplicate {
                    palette.danger
                } else {
                    palette.border
                })
                .child(editor.field.clone()),
        )
        .child(
            button("desktop.explorer.overview.cancel", t.cancel, palette, true)
                .snapshot("desktop.explorer.overview.cancel", Some(ROOT))
                .when_some(editor.modal_focus.as_ref(), |button, focus| {
                    button.track_focus(&focus.cancel)
                })
                .on_click(move |_, window, app| close_editor(&cancel, window, app)),
        )
        .child(
            button_with_fill(
                "desktop.explorer.overview.save",
                if tags && editor.id.is_none() {
                    t.create
                } else {
                    t.save
                },
                palette,
                valid,
                Some(palette.accent),
            )
            .snapshot("desktop.explorer.overview.save", Some(ROOT))
            .when_some(
                editor.modal_focus.as_ref().filter(|_| valid),
                |button, focus| button.track_focus(&focus.save),
            )
            .when(valid, |b| {
                b.on_click(move |_, window, app| save_name(&submit, window, app))
            }),
        )
}

pub(super) fn collection_prompt(
    controls: &Controls,
    editor: &NameEditor,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    window: &Window,
    app: &App,
) -> Option<AnyElement> {
    let focus = editor.modal_focus.as_ref()?;
    let field = editor.field.clone();
    let input = field.read(app).focus.clone();
    let path = [input.clone(), focus.cancel.clone(), focus.save.clone()];
    let focusable = if writable && !editor.name.trim().is_empty() {
        3
    } else {
        2
    };
    let language = &controls.shell.read(app).state.display_language;
    let t = i18n::workbench(language);
    let title = if editor.id.is_some() {
        t.rename
    } else {
        i18n::filters(language).save_as_new_collection
    };
    let viewport = window.viewport_size();
    let close = controls.clone();
    let dismiss: ConfirmAction = Rc::new(move |window, app| close_editor(&close, window, app));
    let card = div()
        .id(DIALOG)
        .track_focus(&focus.layer)
        .snapshot(DIALOG, Some("desktop.shell.root"))
        .snapshot_text(title)
        .occlude()
        .flex()
        .flex_col()
        .gap(px(16.))
        .p(px(24.))
        .rounded(px(12.))
        .bg(palette.bg_elevated)
        .w(px((f32::from(viewport.width) - 20.).clamp(0., 480.)))
        .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(name_fields(
            controls, editor, palette, theme, writable, t, app,
        ));
    let cancel = dismiss.clone();
    let layer = div()
        .id("desktop.explorer.overview.layer")
        .capture_key_down(move |event, window, app| {
            let modifiers = event.keystroke.modifiers;
            match event.keystroke.key.as_str() {
                "escape" if !modifiers.modified() && !input.is_focused(window) => {
                    if !event.is_held {
                        cancel(window, app);
                    }
                }
                "tab"
                    if modifiers.number_of_modifiers() == u8::from(modifiers.shift)
                        && !(input.is_focused(window) && field.read(app).input().composing()) =>
                {
                    let stops = &path[..focusable];
                    let current = stops.iter().position(|focus| focus.is_focused(window));
                    let next = match (current, modifiers.shift) {
                        (Some(index), true) => (index + focusable - 1) % focusable,
                        (Some(index), false) => (index + 1) % focusable,
                        (None, true) => focusable - 1,
                        (None, false) => 0,
                    };
                    window.focus(&stops[next], app);
                }
                _ => return,
            }
            window.prevent_default();
            app.stop_propagation();
        });
    Some(float_confirm(
        layer,
        "desktop.explorer.overview.backdrop",
        card,
        (palette, viewport),
        &dismiss,
    ))
}

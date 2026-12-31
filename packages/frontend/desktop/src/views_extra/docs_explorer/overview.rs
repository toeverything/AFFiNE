use std::{cell::RefCell, rc::Rc};

use affine_i18n::Key;
use affine_store::workspace_db::FavoriteRef;
use ui::{
    AnyElement, App, ClickEvent, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    Controls, Destination, Menu,
    cache::{OverviewOrderCache, favorite_kind, resolve_order},
    collection_create,
    floating_toolbar::{FloatingToolbar, explorer_tooltips_allowed, with_optional_top_tooltip},
    overview_controls::{NameEditor, ROOT, begin_name, name_fields, table_header},
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    open_mode::{OpenMode, is_middle_click, link_open_mode, open_route},
    split_view::{DesktopRoute, DocViewMode},
    views_extra::{
        button, register_explorer_modal,
        scroll::{RowStyle, virtual_scroll_with_offset},
        selection_icon,
    },
};

const CREATE: &str = "desktop.explorer.overview.create";

#[derive(Default)]
pub(super) struct OverviewState {
    pub(super) order: RefCell<Option<OverviewOrderCache>>,
    pub(super) sort: [Option<bool>; 2],
    pub(super) show_header_create: bool,
    pub(super) editor: Option<NameEditor>,
    pub(super) delete: Option<DeletePrompt>,
}

impl OverviewState {
    pub(super) fn reset(&mut self) {
        self.editor = None;
        self.delete = None;
        self.show_header_create = false;
    }
}

#[derive(Clone)]
pub(super) struct OverviewRow {
    pub(super) id: SharedString,
    pub(super) title: SharedString,
    pub(super) color: Option<u32>,
    pub(super) favorite: bool,
    pub(super) selected: bool,
}

pub(super) fn glyph(icon: icons::IconDef, size: f32, color: ui::Hsla) -> ui::Svg {
    svg()
        .data(icon.svg.as_bytes())
        .size(px(size))
        .flex_shrink(0.0)
        .text_color(color)
}

pub(super) fn icon_button(
    id: impl Into<ui::ElementId>,
    icon: icons::IconDef,
    palette: DesktopPalette,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .flex_shrink(0.)
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .child(glyph(icon, 16., palette.text_secondary))
        .when(enabled, |b| {
            b.tab_stop(true)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
        })
        .when(!enabled, |b| b.opacity(0.55))
}

pub(super) fn header_create(
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
) -> Stateful<Div> {
    let id = "desktop.explorer.collection.header_create";
    let controls = controls.clone();
    icon_button(id, icons::PLUS, palette, writable)
        .size(px(32.))
        .snapshot(
            ui::snap_id!("desktop.explorer.collection.header_create"),
            Some(ui::snap_id!("{ROOT}")),
        )
        .when(writable, |b| {
            b.on_click(move |_, window, app| begin_name(&controls, None, window, app))
        })
}

pub(super) fn dot(color: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_shrink(0.)
        .rounded(px(size / 2.))
        .bg(ui::rgb(color & 0x00ff_ffff))
}

pub(super) fn render(
    controls: &Controls,
    destination: Destination,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    window: &mut Window,
    app: &mut App,
) -> Div {
    let (rows, keys, count) = resolve_order(controls, destination, theme, writable, app);
    let collections = destination == Destination::Collections;
    let state = controls.state.read(app);
    let edit = state.navigation_list.editor.as_ref();
    let selecting = state.selecting && writable;
    let language = &controls.shell.read(app).state.display_language;
    let locale = Locale::parse(language);
    let (title, create) = if collections {
        (
            Key::ShellWorkbenchCollections.t(locale),
            Key::ShellWorkbenchNewCollection.t(locale),
        )
    } else {
        (
            Key::ShellWorkbenchTags.t(locale),
            Key::ShellWorkbenchNewTag.t(locale),
        )
    };
    let add = {
        let controls = controls.clone();
        move |_: &ClickEvent, window: &mut Window, app: &mut App| {
            begin_name(&controls, None, window, app)
        }
    };
    let create_button = button(CREATE, create, palette, writable)
        .rounded(px(8.))
        .border_1()
        .border_color(palette.border)
        .snapshot(ui::snap_id!("{CREATE}"), Some(ui::snap_id!("{ROOT}")))
        .when(writable, |b| b.on_click(add.clone()));
    let tag_create = edit.filter(|editor| !collections && editor.id.is_none());
    let has_create_form = tag_create.is_some();
    let head = div()
        .h(px(100.))
        .flex_shrink(0.)
        .pt(px(48.))
        .pb(px(20.))
        .pl(px(24.))
        .pr(px(16.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(title),
        )
        .child(create_button);
    let create_form = tag_create.map(|editor| {
        div()
            .id("desktop.explorer.overview.create_form")
            .snapshot(
                ui::snap_id!("desktop.explorer.overview.create_form"),
                Some(ui::snap_id!("{ROOT}")),
            )
            .mx(px(16.))
            .mb(px(4.))
            .p(px(8.))
            .rounded(px(8.))
            .bg(palette.bg_surface)
            .child(name_fields(
                controls,
                editor,
                palette,
                theme,
                writable,
                locale,
                Some(window),
                app,
            ))
    });
    let body = div().flex().flex_col().flex_1().min_h_0().relative();
    let popup = render_delete(controls, (palette, theme, writable), window, app);
    if rows.is_empty() {
        let (illustration, empty_title, empty_desc, actions) = if collections {
            let add_btn = super::empty_action_button(
                (
                    "desktop.explorer.overview.empty_create",
                    ui::snap_id!("desktop.explorer.overview.empty_create"),
                ),
                ui::snap_id!("{ROOT}"),
                icons::VIEW_LAYERS,
                Key::ShellEmptyCollectionsAdd.t(locale),
                palette,
                theme,
                writable,
            )
            .when(writable, |b| b.on_click(add.clone()))
            .into_any_element();
            (
                ui_tokens::illustrations::IllustrationId::CollectionList,
                Key::ShellEmptyCollectionsTitle.t(locale),
                Key::ShellEmptyCollectionsDescription.t(locale),
                vec![add_btn],
            )
        } else {
            (
                ui_tokens::illustrations::IllustrationId::TagList,
                Key::ShellEmptyTagsTitle.t(locale),
                Key::ShellEmptyTagsDescription.t(locale),
                Vec::new(),
            )
        };
        let empty_view = super::render_empty_layout(
            super::EmptyLayoutSpec {
                illustration,
                title: empty_title,
                description: empty_desc,
                illustration_snapshot: ui::snap_id!("desktop.explorer.overview.empty_illustration"),
                title_snapshot: ui::snap_id!("desktop.explorer.overview.empty_title"),
                description_snapshot: ui::snap_id!("desktop.explorer.overview.empty_description"),
                snapshot_parent: ui::snap_id!("{ROOT}"),
                actions,
            },
            &controls.shell,
            palette,
            theme,
            window,
            app,
        );
        return body
            .child(head)
            .children(create_form)
            .child(empty_view)
            .children(popup);
    }
    let toolbar = if writable {
        let format_count = |locale, count| {
            if collections {
                affine_i18n::desktop_selection_collection_count(locale, count as u64)
            } else {
                affine_i18n::desktop_selection_tag_count(locale, count as u64)
            }
        };
        FloatingToolbar {
            key: controls.location.key("overview-selection-toolbar-motion"),
            selection: selecting.then_some(count),
            snapshot: ui::snap_id!("desktop.explorer.overview.selection"),
            count_snapshot: ui::snap_id!("desktop.explorer.overview.selection.count"),
            parent: ui::snap_id!("{ROOT}"),
            locale,
            palette,
            theme,
            allow_tooltips: explorer_tooltips_allowed(controls, app),
        }
        .render_with_count(window, app, format_count, |buttons| {
            let close = buttons.button(
                (
                    "selection-close",
                    ui::snap_id!("desktop.explorer.overview.selection.close"),
                ),
                icons::CLOSE,
                None,
                true,
                controls.change(|state, _| state.leave_selection()),
            );
            let (rows, controls) = (rows.clone(), controls.clone());
            let delete = buttons.button(
                (
                    "selection-delete",
                    ui::snap_id!("desktop.explorer.overview.selection.delete"),
                ),
                icons::DELETE,
                Some(Key::ShellWorkbenchDelete.t(locale)),
                buttons.has_selection,
                move |_, window, app| {
                    let ids = rows
                        .iter()
                        .filter(|row| row.selected)
                        .map(|row| row.id.to_string())
                        .collect();
                    request_delete(&controls, ids, window, app);
                },
            );
            (close, None, delete)
        })
    } else {
        None
    };
    let table = table_header(
        controls,
        &rows,
        (selecting, count),
        palette,
        locale,
        writable,
        app,
    );
    let list_controls = controls.clone();
    let scroll_state = controls.state.clone();
    let key = controls.location.key(if collections {
        "desktop.explorer.collections.scroll"
    } else {
        "desktop.explorer.tags.scroll"
    });
    let heading = RefCell::new(Some(
        div()
            .child(head)
            .child(table)
            .children(create_form)
            .into_any_element(),
    ));
    body.child(virtual_scroll_with_offset(
        key.clone(),
        key,
        keys,
        RowStyle::Overview {
            create_form: has_create_form,
        },
        move |key, _, app| match key.overview_index() {
            Some(index) => rows.get(index).map_or_else(
                || div().into_any_element(),
                |row| {
                    render_row(index, row, &list_controls, (palette, theme, writable), app)
                        .into_any_element()
                },
            ),
            None => heading
                .borrow_mut()
                .take()
                .unwrap_or_else(|| div().into_any_element()),
        },
        move |offset, window, app| {
            let show = collections && offset > 80.;
            if scroll_state.read(app).navigation_list.show_header_create != show {
                let state = scroll_state.clone();
                window.on_next_frame(move |_, app| {
                    state.update(app, |state, cx| {
                        if state.navigation_list.show_header_create != show {
                            state.navigation_list.show_header_create = show;
                            cx.notify();
                        }
                    });
                });
            }
        },
    ))
    .children(toolbar)
    .children(popup)
}

fn render_row(
    index: usize,
    row: &OverviewRow,
    controls: &Controls,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    app: &App,
) -> Stateful<Div> {
    let state = controls.state.read(app);
    let destination = controls.destination(app);
    let id = row.id.clone();
    let selecting = state.selecting && writable;
    let collection = destination == Destination::Collections;
    let editing_tag = state
        .navigation_list
        .editor
        .as_ref()
        .filter(|editor| !collection && editor.id.as_ref() == Some(&id));
    let row_id = ui::snap_id!("desktop.explorer.group.{index}");
    let mut item = div()
        .id(("explorer-group", index))
        .snapshot(row_id, Some(ui::snap_id!("{ROOT}")))
        .snapshot_text(row.title.clone())
        .h(px(54.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .when(selecting, |item| {
            item.child(selection_icon(row.selected, palette))
        })
        .when(editing_tag.is_none(), |item| {
            let lead = row.color.map_or_else(
                || glyph(icons::VIEW_LAYERS, 24., palette.text_secondary).into_any_element(),
                |color| dot(color, 8.).into_any_element(),
            );
            item.child(
                div()
                    .size(px(24.))
                    .flex()
                    .flex_shrink(0.)
                    .items_center()
                    .justify_center()
                    .child(lead),
            )
        });
    if let Some(editor) = editing_tag {
        let locale = controls.shell.read(app).state.locale();
        return item.child(name_fields(
            controls, editor, palette, theme, writable, locale, None, app,
        ));
    }
    item = item.child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(row.title.clone()),
    );
    if selecting {
        item.on_click(controls.change(move |s, _| s.toggle(&id)))
    } else {
        let route = if collection {
            DesktopRoute::Collection(id.to_string())
        } else {
            DesktopRoute::Tag(id.to_string())
        };
        let click_controls = controls.clone();
        let click_route = route.clone();
        let click_id = id.clone();
        let aux_controls = controls.clone();
        let mut item = item
            .child(row_actions(
                controls,
                row,
                (palette, theme, writable, collection),
                app,
            ))
            .on_click(move |event, window, app| {
                if writable && event.modifiers().shift {
                    click_controls.start_selection(&click_id, window, app);
                } else {
                    open_overview_route(
                        &click_controls,
                        &click_route,
                        link_open_mode(event, window),
                        app,
                    );
                }
            });
        item.interactivity().on_aux_click(move |event, _, app| {
            if is_middle_click(event) {
                app.stop_propagation();
                open_overview_route(&aux_controls, &route, OpenMode::NewTab, app);
            }
        });
        item
    }
}

fn open_overview_route(controls: &Controls, route: &DesktopRoute, mode: OpenMode, app: &mut App) {
    controls.shell.update(app, |shell, cx| {
        let Some(index) = controls.location.pane_index(shell) else {
            return;
        };
        shell.state.split.focus_pane(index);
        controls.state.update(cx, |state, cx| {
            if mode == OpenMode::ActiveView {
                state.leave_selection();
                state.navigation_list.reset();
            }
            state.popup = None;
            cx.notify();
        });
        open_route(shell, route, mode, cx);
        cx.notify();
    });
}

fn row_actions(
    controls: &Controls,
    row: &OverviewRow,
    (palette, theme, writable, collection): (DesktopPalette, ThemeMode, bool, bool),
    app: &App,
) -> Stateful<Div> {
    let id = &row.id;
    let shell_read = controls.shell.read(app);
    let locale = shell_read.state.locale();
    let can_favorite = shell_read.can_favorite_in_workspace();
    let tip_snap = ui::snap_id!("desktop.explorer.overview.action.tooltip");
    let allow_tip = writable && explorer_tooltips_allowed(controls, app);
    let icon = if row.favorite {
        icons::FAVORITED
    } else {
        icons::FAVORITE
    };
    let action = |name: &'static str, icon, enabled| {
        let snap = ui::snap_id!("desktop.explorer.overview.{name}.{id}");
        icon_button((name, ui::hash(id)), icon, palette, enabled)
            .snapshot(snap, Some(ui::snap_id!("{ROOT}")))
    };
    let mut actions = div()
        .id(("desktop.explorer.overview.actions", ui::hash(id)))
        .on_click(|_, _, app| app.stop_propagation())
        .flex()
        .items_center()
        .when(collection && writable, |bar| {
            bar.child(collection_create::add_doc_button(
                ("explorer-collection-add-doc", ui::hash(id)),
                ui::snap_id!("desktop.explorer.collection.add_doc.{id}"),
                controls,
                id,
                palette,
            ))
        })
        .child(
            action("favorite", icon, can_favorite).when(can_favorite, |b| {
                b.on_click(row_action(controls, id, RowAction::Favorite))
            }),
        )
        .child(with_optional_top_tooltip(
            action("edit", icons::EDIT, writable).when(writable, |b| {
                b.on_click(row_action(controls, id, RowAction::Rename))
            }),
            allow_tip,
            Key::ShellWorkbenchRename.t(locale),
            theme,
            tip_snap.clone(),
        ))
        .when(collection, |bar| {
            bar.child(with_optional_top_tooltip(
                action("rules", icons::FILTER, writable).when(writable, |b| {
                    b.on_click(row_action(controls, id, RowAction::Rules))
                }),
                allow_tip,
                Key::ShellWorkbenchEditCollection.t(locale),
                theme,
                tip_snap.clone(),
            ))
        })
        .child(
            action("more", icons::MORE_VERTICAL, writable || collection)
                .when(writable || collection, |b| {
                    controls.popup_button(b, Menu::Row(id.clone()), app)
                }),
        );
    actions
        .interactivity()
        .on_aux_click(|_, _, app| app.stop_propagation());
    actions
}

#[derive(Clone, Copy)]
pub(super) enum RowAction {
    Favorite,
    Rename,
    Rules,
    Tab,
    Split,
    Delete,
}

pub(super) fn row_action(
    controls: &Controls,
    id: &SharedString,
    action: RowAction,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (controls, id) = (controls.clone(), id.clone());
    move |_, window, app| {
        app.stop_propagation();
        controls.state.update(app, |s, cx| {
            s.popup = None;
            cx.notify();
        });
        if matches!(action, RowAction::Rename) {
            begin_name(&controls, Some(id.clone()), window, app);
        } else if matches!(action, RowAction::Delete) {
            request_delete(&controls, vec![id.to_string()], window, app);
        } else {
            let destination = controls.destination(app);
            controls.shell.update(app, |shell, cx| {
                let Some(index) = controls.location.pane_index(shell) else {
                    return;
                };
                let route = DesktopRoute::Collection(id.to_string());
                match action {
                    RowAction::Favorite if shell.can_favorite_in_workspace() => {
                        let target = FavoriteRef::new(favorite_kind(destination), id.as_ref());
                        // `0.27.5` shows a toast for a collection row and none for a tag row.
                        if destination == Destination::Collections {
                            shell.toggle_favorite_with_toast(&target, cx);
                        } else {
                            shell.state.store.toggle_favorite_target(&target);
                        }
                        shell.flush_persistence();
                    }
                    RowAction::Rules if !shell.is_workspace_readonly() => {
                        shell.state.open_collection_editor(&id, Some(true));
                    }
                    RowAction::Tab | RowAction::Split => {
                        shell.sync_editors(cx);
                        shell.state.split.focus_pane(index);
                        let scope = shell.state.current_scope();
                        if matches!(action, RowAction::Tab) {
                            shell.state.split.active_mut().open_tab(
                                scope,
                                route,
                                DocViewMode::Page,
                            );
                            shell.state.split.sync_app_tab();
                        } else {
                            shell
                                .state
                                .split
                                .open_in_split(scope, route, DocViewMode::Page);
                        }
                    }
                    _ => return,
                }
                cx.notify();
            });
        }
    }
}

pub(super) struct DeletePrompt {
    ids: Vec<String>,
    focus: ConfirmFocus,
    scroll: OverlayScroll,
}

pub(super) fn request_delete(
    controls: &Controls,
    ids: Vec<String>,
    window: &mut Window,
    app: &mut App,
) {
    let shell = controls.shell.read(app);
    if ids.is_empty()
        || shell.is_workspace_readonly()
        || controls.location.pane_index(shell).is_none()
    {
        return;
    }
    if controls.destination(app) == Destination::Collections {
        delete_rows(controls, &ids, window, app);
        return;
    }
    let focus = ConfirmFocus::new(app);
    window.focus(focus.initial(true), app);
    controls.state.update(app, |state, cx| {
        state.navigation_list.delete = Some(DeletePrompt {
            ids,
            focus,
            scroll: OverlayScroll::default(),
        });
        cx.notify();
    });
    let (weak, location) = (controls.state.downgrade(), controls.location.clone());
    register_explorer_modal(
        &controls.shell,
        controls.state.entity_id(),
        move |shell, app| {
            weak.upgrade()?.read(app).navigation_list.delete.as_ref()?;
            Some(location.pane_index(shell).is_some())
        },
        app,
    );
}

fn delete_rows(controls: &Controls, ids: &[String], window: &mut Window, app: &mut App) {
    let collections = controls.destination(app) == Destination::Collections;
    controls.shell.update(app, |shell, cx| {
        if !shell.is_workspace_readonly() && controls.location.pane_index(shell).is_some() {
            let store = &mut shell.state.store;
            let changed = if collections {
                store.delete_collections(ids)
            } else {
                store.delete_tags(ids)
            };
            if changed {
                shell.flush_persistence();
                cx.notify();
                // `0.27.5` shows a toast after the tag delete and none after the collection one.
                if !collections {
                    let locale = shell.state.locale();
                    let message = match ids.len() {
                        1 => Key::ShellToastTagDeleted.t(locale).to_owned(),
                        count => affine_i18n::shell_toast_tags_deleted(locale, count as u64),
                    };
                    shell.show_line_toast(message, cx);
                }
            }
        }
    });
    controls.state.update(app, |state, cx| {
        state.navigation_list.delete = None;
        state.leave_selection();
        cx.notify();
    });
    window.focus(&controls.focus, app);
}

fn render_delete(
    controls: &Controls,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    window: &Window,
    app: &App,
) -> Option<AnyElement> {
    let prompt = controls.state.read(app).navigation_list.delete.as_ref()?;
    let shell = controls.shell.read(app);
    let language = &shell.state.display_language;
    let locale = Locale::parse(language);
    let description = match prompt.ids.as_slice() {
        [id] => shell.state.store.tag_label(id),
        ids => affine_i18n::shell_selection_count(locale, &ids.len()),
    };
    let (cancel, accept, ids) = (controls.clone(), controls.clone(), prompt.ids.clone());
    let dismiss: ConfirmAction = Rc::new(move |window, app| {
        cancel.state.update(app, |state, cx| {
            state.navigation_list.delete = None;
            cx.notify();
        });
        window.focus(&cancel.focus, app);
    });
    let confirm: ConfirmAction =
        Rc::new(move |window, app| delete_rows(&accept, &ids, window, app));
    let viewport = window.viewport_size();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.explorer.overview.delete",
            close: "desktop.explorer.overview.delete.close",
            cancel: "desktop.explorer.overview.delete.cancel",
            confirm: "desktop.explorer.overview.delete.confirm",
            close_icon: ui::snap_id!("desktop.explorer.overview.delete.icon"),
            title: ui::snap_id!("desktop.explorer.overview.delete.title"),
            body: ui::snap_id!("desktop.explorer.overview.delete.body"),
            description: ui::snap_id!("desktop.explorer.overview.delete.description"),
        },
        title: Key::ShellWorkbenchDelete.t(locale).into(),
        description: description.into(),
        confirm_label: Key::ShellWorkbenchDelete.t(locale).into(),
        language,
        writable,
        focus: &prompt.focus,
        scroll: &prompt.scroll,
        entity: controls.shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme,
        palette,
        dismiss: dismiss.clone(),
        confirm: confirm.clone(),
    }
    .render(Some(window));
    let (focus, cancel) = (prompt.focus.clone(), dismiss.clone());
    let layer = div()
        .id("desktop.explorer.overview.delete.layer")
        .capture_key_down(move |event, window, app| {
            match confirm_key(&focus, writable, event, window, app) {
                Some(ConfirmKey::Dismiss) => cancel(window, app),
                Some(ConfirmKey::Confirm) => confirm(window, app),
                None => {}
            }
        });
    Some(float_confirm(
        layer,
        "desktop.explorer.overview.delete.backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ui::{PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point};

    use super::*;
    use crate::views_extra::docs_explorer::overview_controls::COLORS;
    use crate::{DesktopAppState, views_extra::docs_explorer::tests::ExplorerShell};

    const COLLECTIONS: &str = "desktop.explorer.nav.collections";
    const TAGS: &str = "desktop.explorer.nav.tags";
    const SORT: &str = "desktop.explorer.overview.sort";
    const SELECT: &str = "desktop.explorer.overview.select_all";
    const DELETE: &str = "desktop.explorer.overview.selection.delete";
    const SAVE: &str = "desktop.explorer.overview.save";
    const PROMPT: &str = "desktop.collection_prompt";
    const PROMPT_SAVE: &str = "desktop.collection_prompt.save";
    const PLUS: &str = "desktop.explorer.collection.header_create";

    fn showcase(theme: ThemeMode) -> ExplorerShell {
        ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(theme, "2026-12-05"),
        )
    }

    #[test]
    fn tag_overview_defaults_to_newest_update_and_refreshes_date_only_edits() {
        use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};

        const DATE_BASE: i64 = 2_000_000_000_000;
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
        let db = state.store.directory.db_mut();
        for (id, name, date) in [
            ("older", "Alpha", 10),
            ("newer", "Zebra", 20),
            ("same-date", "Bravo", 20),
        ] {
            let edit = NavigationEdit::CreateTag(WorkspaceTag {
                id: id.into(),
                name: name.into(),
                color: "--affine-tag-blue".into(),
            });
            assert!(
                db.edit_navigation(&edit, DATE_BASE + date)
                    .unwrap()
                    .is_some()
            );
        }
        state.store.load_navigation();
        let shell = ExplorerShell::open(1280, 800, state);
        shell.click(TAGS);
        let titles = || {
            shell.update(|_, window, _| {
                let frame = window.frame_snapshot();
                std::array::from_fn::<_, 3, _>(|index| {
                    frame.elements[&format!("desktop.explorer.group.{index}")]
                        .text
                        .clone()
                        .unwrap()
                })
            })
        };
        assert_eq!(titles(), ["Zebra", "Bravo", "Alpha"]);

        shell.update(|shell, _, cx| {
            let db = shell.state.store.directory.db_mut();
            for (name, date) in [("Temporary name", 29), ("Alpha", 30)] {
                let edit = NavigationEdit::RenameTag {
                    id: "older".into(),
                    name: name.into(),
                };
                assert!(
                    db.edit_navigation(&edit, DATE_BASE + date)
                        .unwrap()
                        .is_some()
                );
            }
            shell.state.store.load_navigation();
            cx.notify();
        });
        shell.window.request_frame();
        assert_eq!(titles(), ["Alpha", "Zebra", "Bravo"]);
    }

    fn first_row_y(shell: &ExplorerShell) -> f32 {
        shell.update(|_, window, _| {
            window.frame_snapshot().elements["desktop.explorer.group.0"]
                .bounds
                .y
        })
    }

    fn wheel(shell: &ExplorerShell, delta: f32) {
        let y = first_row_y(shell);
        let position = point(px(620.), px(360.));
        shell
            .window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        shell.window.request_frame();
        shell.window.request_frame();
        assert_eq!(first_row_y(shell), y + delta);
    }

    fn check_frame(shell: &ExplorerShell, file: &str) {
        shell.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let topbar = frame.elements["desktop.workbench.topbar"].bounds;
            for id in ["desktop.explorer.nav.docs", COLLECTIONS, TAGS] {
                let bounds = frame.elements[id].bounds;
                assert!(
                    bounds.y >= topbar.y && bounds.y + bounds.height <= topbar.y + topbar.height,
                    "{id}"
                );
            }
            assert!(!frame.elements.contains_key("desktop.explorer.display"));
            let list = frame.elements[SORT].bounds;
            assert!(list.y > topbar.y + topbar.height);
            let violations = ui::audit_frame_snapshot(&frame);
            assert!(violations.is_empty(), "{violations:?}");
            if let Some(dir) = std::env::var_os("AFFINE_OVERVIEW_SHOT_DIR").map(PathBuf::from) {
                std::fs::create_dir_all(&dir).expect("screenshot directory");
                let frame = window.render_to_image().expect("overview image");
                assert_eq!(frame.dimensions(), (1280, 800));
                frame.save(dir.join(file)).expect("save screenshot");
            }
        });
    }

    #[test]
    fn collections_and_tags_overview_use_one_header_and_pass_frame_audit() {
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let shell = showcase(theme);
            for (nav, route) in [(COLLECTIONS, "collections"), (TAGS, "tags")] {
                shell.click(nav);
                check_frame(&shell, &format!("{route}-{name}.png"));
            }
        }
    }

    #[test]
    fn collection_header_create_crosses_scroll_threshold_and_opens_the_new_collection() {
        let shell = showcase(ThemeMode::Light);
        shell.update(|view, _, cx| {
            for index in 0..32 {
                assert!(
                    view.state
                        .store
                        .create_collection(&format!("Collection {index}"))
                );
            }
            cx.notify();
        });
        shell.click(COLLECTIONS);
        assert!(!shell.contains(PLUS));
        wheel(&shell, -80.);
        assert!(!shell.contains(PLUS));
        wheel(&shell, -1.);
        assert!(shell.contains(PLUS));
        wheel(&shell, 1.);
        assert!(!shell.contains(PLUS));
        wheel(&shell, -1.);
        shell.click(PLUS);
        shell.key("q");
        shell.key("enter");
        shell.update(|view, _, _| {
            let DesktopRoute::Collection(id) = view.state.split.active().active_route() else {
                panic!("expected the new collection route");
            };
            assert_eq!(
                view.state
                    .store
                    .collection_record(id)
                    .expect("collection")
                    .name,
                "q"
            );
        });
        assert!(shell.contains("desktop.explorer.breadcrumb.collections"));
        assert!(shell.contains("desktop.explorer.collection.add_rules"));
        assert!(!shell.contains("desktop.explorer.display"));
    }

    #[test]
    fn overview_sort_three_state_selection_and_collection_batch_delete() {
        let shell = showcase(ThemeMode::Light);
        shell.click(COLLECTIONS);
        shell.click(SORT);
        let first = |shell: &ExplorerShell| {
            shell.update(|_, window, _| {
                let frame = window.frame_snapshot();
                frame.elements["desktop.explorer.group.0"].text.clone()
            })
        };
        let ascending = first(&shell);
        shell.click(SORT);
        assert_ne!(ascending, first(&shell));
        let count = |shell: &ExplorerShell| shell.update(|s, _, _| s.state.store.collections.len());
        let original = count(&shell);
        shell.click(SELECT);
        shell.click("desktop.explorer.group.0");
        shell.click(SELECT);
        shell.click(SELECT);
        shell.click("desktop.explorer.group.0");
        shell.click(DELETE);
        assert_eq!(count(&shell), original - 1);
        assert!(!shell.contains("desktop.explorer.overview.selection"));
    }

    #[test]
    fn collection_operations_favorite_rename_and_open_rules() {
        use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

        let shell = showcase(ThemeMode::Light);
        let id = "col-rust-core";
        shell.click(COLLECTIONS);
        shell.click(&format!("desktop.explorer.overview.favorite.{id}"));
        shell.update(|view, _, _| {
            assert!(
                view.state
                    .store
                    .is_favorite(&FavoriteRef::new(FavoriteKind::Collection, id))
            );
        });
        shell.click(&format!("desktop.explorer.overview.edit.{id}"));
        shell.key("end");
        shell.key("q");
        shell.click(PROMPT_SAVE);
        shell.update(|view, _, _| {
            assert!(
                view.state
                    .store
                    .collection_record(id)
                    .expect("collection")
                    .name
                    .ends_with('q')
            );
        });
        shell.click(&format!("desktop.explorer.overview.rules.{id}"));
        assert!(shell.contains("desktop.collection_editor"));
    }

    #[test]
    fn overview_toasts_a_collection_favorite_and_a_tag_create_update_and_delete_only() {
        use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
        use ui_i18n::Locale;

        let t = |key: Key| key.t(Locale::En).to_owned();
        let tag_count =
            showcase(ThemeMode::Light).update(|view, _, _| view.state.store.views().tags.len());
        let cases: [(&str, &dyn Fn(&ExplorerShell), Vec<String>); 9] = [
            (
                "collection favorite",
                &|shell| {
                    shell.click(COLLECTIONS);
                    shell.click("desktop.explorer.overview.favorite.col-rust-core");
                },
                vec![t(Key::ShellToastAddedToFavorites)],
            ),
            (
                "collection unfavorite",
                &|shell| {
                    shell.update(|view, _, _| {
                        view.state.store.toggle_favorite_target(&FavoriteRef::new(
                            FavoriteKind::Collection,
                            "col-rust-core",
                        ));
                    });
                    shell.click(COLLECTIONS);
                    shell.click("desktop.explorer.overview.favorite.col-rust-core");
                },
                vec![t(Key::ShellToastRemovedFromFavorites)],
            ),
            (
                "tag favorite",
                &|shell| {
                    shell.click(TAGS);
                    shell.click("desktop.explorer.overview.favorite.architecture");
                },
                vec![],
            ),
            (
                "collection rename",
                &|shell| {
                    shell.click(COLLECTIONS);
                    shell.click("desktop.explorer.overview.edit.col-rust-core");
                    shell.key("end");
                    shell.key("q");
                    shell.click(PROMPT_SAVE);
                },
                vec![],
            ),
            (
                "tag create",
                &|shell| {
                    shell.click(TAGS);
                    shell.click(CREATE);
                    shell.key("q");
                    shell.key("enter");
                },
                vec![t(Key::ShellToastTagCreated)],
            ),
            (
                "tag update",
                &|shell| {
                    shell.click(TAGS);
                    shell.click("desktop.explorer.overview.edit.architecture");
                    shell.key("end");
                    shell.key("w");
                    shell.key("enter");
                },
                vec![t(Key::ShellToastTagUpdated)],
            ),
            (
                "tag delete",
                &|shell| {
                    shell.click(TAGS);
                    shell.click("desktop.explorer.overview.more.architecture");
                    shell.click("desktop.explorer.overview.menu.delete");
                    shell.click("desktop.explorer.overview.delete.confirm");
                },
                vec![t(Key::ShellToastTagDeleted)],
            ),
            (
                "tag batch delete",
                &|shell| {
                    shell.click(TAGS);
                    shell.click(SELECT);
                    shell.click(SELECT);
                    shell.click(DELETE);
                    shell.click("desktop.explorer.overview.delete.confirm");
                },
                vec![affine_i18n::shell_toast_tags_deleted(
                    Locale::En,
                    tag_count as u64,
                )],
            ),
            (
                "collection batch delete",
                &|shell| {
                    shell.click(COLLECTIONS);
                    shell.click(SELECT);
                    shell.click("desktop.explorer.group.0");
                    shell.click(DELETE);
                },
                vec![],
            ),
        ];
        assert!(tag_count > 1);
        for (name, act, expected) in cases {
            let shell = showcase(ThemeMode::Light);
            act(&shell);
            let toasts = shell.update(|view, _, cx| {
                let now = crate::motion::now_ms(cx);
                view.notifications
                    .line_toasts
                    .views(now)
                    .into_iter()
                    .map(|toast| toast.message.to_string())
                    .collect::<Vec<_>>()
            });
            assert_eq!(toasts, expected, "{name}");
        }
    }

    #[test]
    fn tag_palette_rejects_duplicate_names_and_confirms_single_and_batch_deletes() {
        let shell = showcase(ThemeMode::Light);
        shell.click(TAGS);
        shell.click(CREATE);
        shell.click("desktop.explorer.overview.palette");
        for color in COLORS {
            assert!(shell.contains(&format!("desktop.explorer.overview.color.{color}")));
        }
        shell.click(&format!("desktop.explorer.overview.color.{}", COLORS[0]));
        shell.key("q");
        shell.key("enter");
        let id = shell.update(|view, _, _| {
            let views = view.state.store.views();
            let item = views
                .tags
                .iter()
                .find(|tag| tag.definition.name == "q")
                .expect("new tag");
            assert_eq!(item.definition.color, COLORS[0]);
            item.definition.id.clone()
        });
        shell.click(CREATE);
        shell.key("q");
        shell.key("enter");
        assert!(shell.contains("desktop.explorer.overview.name"));
        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.overview.name"));
        shell.click(&format!("desktop.explorer.overview.edit.{id}"));
        shell.key("end");
        shell.key("w");
        shell.click("desktop.explorer.overview.palette");
        shell.click(&format!("desktop.explorer.overview.color.{}", COLORS[4]));
        shell.key("enter");
        shell.update(|view, _, _| {
            let views = view.state.store.views();
            let tag = &views.tag(&id).expect("edited tag").definition;
            assert_eq!(tag.name, "qw");
            assert_eq!(tag.color, COLORS[4]);
        });
        shell.click(&format!("desktop.explorer.overview.more.{id}"));
        shell.click("desktop.explorer.overview.menu.delete");
        assert!(shell.contains("desktop.explorer.overview.delete"));
        shell.key("escape");
        shell.update(|view, _, _| assert!(view.state.store.views().tag(&id).is_some()));
        shell.click(&format!("desktop.explorer.overview.more.{id}"));
        shell.click("desktop.explorer.overview.menu.delete");
        shell.click("desktop.explorer.overview.delete.confirm");
        shell.update(|view, _, _| assert!(view.state.store.views().tag(&id).is_none()));
        shell.click(SELECT);
        shell.click(SELECT);
        shell.click(DELETE);
        assert!(shell.contains("desktop.explorer.overview.delete"));
        shell.click("desktop.explorer.overview.delete.confirm");
        shell.update(|view, _, _| assert!(view.state.store.views().tags.is_empty()));
    }

    #[test]
    fn escape_closes_collection_prompts_after_focus_moves_and_unwinds_tag_palette_first() {
        let shell = showcase(ThemeMode::Light);
        shell.click(COLLECTIONS);

        let focused = || shell.update(|_, window, cx| window.focused(cx));
        shell.click(CREATE);
        let input_focus = focused().expect("new collection input focus");
        let blank = shell.update(|_, window, _| {
            let card = window.frame_snapshot().elements[PROMPT].bounds;
            point(px(card.x + 8.), px(card.y + 8.))
        });
        shell.window.simulate_click(blank);
        shell.window.request_frame();
        assert!(shell.contains(PROMPT));
        assert_ne!(focused(), Some(input_focus));
        shell.key("escape");
        assert!(!shell.contains(PROMPT));

        shell.click("desktop.explorer.overview.edit.col-rust-core");
        let input_focus = focused().expect("rename input focus");
        shell.key("tab");
        assert_ne!(focused(), Some(input_focus));
        shell.key("escape");
        assert!(!shell.contains(PROMPT));

        shell.click(TAGS);
        shell.click("desktop.explorer.overview.edit.architecture");
        shell.click("desktop.explorer.overview.palette");
        let swatch = format!("desktop.explorer.overview.color.{}", COLORS[0]);
        assert!(shell.contains(&swatch));
        shell.key("escape");
        assert!(!shell.contains(&swatch));
        assert!(shell.contains("desktop.explorer.overview.name"));
        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.overview.name"));
    }

    #[test]
    fn collection_menu_new_page_matches_the_adjacent_items_and_opens_confirmation() {
        let shell = showcase(ThemeMode::Light);
        shell.click(COLLECTIONS);
        shell.click("desktop.explorer.overview.more.col-rust-core");
        let new_page = "desktop.explorer.overview.menu.new_page";
        shell.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let bounds = frame.elements[new_page].bounds;
            for id in [
                "desktop.explorer.overview.menu.favorite",
                "desktop.explorer.overview.menu.tab",
            ] {
                let sibling = frame.elements[id].bounds;
                assert_eq!(
                    (bounds.x, bounds.width, bounds.height),
                    (sibling.x, sibling.width, sibling.height)
                );
            }
            if let Some(dir) = std::env::var_os("AFFINE_D6_R2_SHOT_DIR").map(PathBuf::from) {
                std::fs::create_dir_all(&dir).expect("evidence directory");
                window
                    .render_to_image()
                    .expect("collection menu image")
                    .save(dir.join("collection-menu.png"))
                    .expect("save collection menu image");
            }
        });
        shell.click(new_page);
        assert!(shell.contains("desktop.explorer.collection_create"));
    }

    #[test]
    fn readonly_overviews_block_new_items_and_row_edits() {
        let shell = showcase(ThemeMode::Light);
        shell.update(|shell, _, cx| {
            let store = &mut shell.state.store;
            store.set_workspace_frozen(Some(store.active_workspace().id.clone()));
            cx.notify();
        });
        for (nav, id) in [(COLLECTIONS, "col-rust-core"), (TAGS, "architecture")] {
            shell.click(nav);
            shell.click(CREATE);
            assert!(!shell.contains("desktop.explorer.overview.name"));
            assert!(!shell.contains(PROMPT));
            shell.click(&format!("desktop.explorer.overview.edit.{id}"));
            assert!(!shell.contains("desktop.explorer.overview.name"));
            assert!(!shell.contains(PROMPT));
            shell.click(SELECT);
            assert!(!shell.contains("desktop.explorer.overview.selection"));
        }
    }

    #[test]
    fn tag_overview_new_tag_expands_form_keeps_button_and_fits_narrow_window() {
        let shell = showcase(ThemeMode::Light);
        shell.click(TAGS);
        shell.click(CREATE);
        shell.update(|_, window, _| {
            let frame = window.frame_snapshot();
            for id in [
                CREATE,
                "desktop.explorer.overview.create_form",
                "desktop.explorer.overview.palette",
                "desktop.explorer.overview.name",
                "desktop.explorer.overview.cancel",
                SAVE,
            ] {
                assert!(frame.elements.contains_key(id), "missing {id}");
            }
            assert!(frame.elements[CREATE].interactive);
            assert!(!frame.elements[SAVE].interactive);
            let form = frame.elements["desktop.explorer.overview.create_form"].bounds;
            let row0 = frame.elements["desktop.explorer.group.0"].bounds;
            assert!(
                form.y + form.height <= row0.y + 0.5,
                "create form ({form:?}) overlapped group.0 ({row0:?})"
            );
            let violations = ui::audit_frame_snapshot(frame);
            assert!(violations.is_empty(), "{violations:?}");
        });

        // Blank whitespace keeps Create disabled and Enter inert.
        shell.key("space");
        shell.key("space");
        shell.key("enter");
        assert!(shell.contains("desktop.explorer.overview.create_form"));

        // Switch dot color and create tag.
        shell.click("desktop.explorer.overview.palette");
        shell.click(&format!("desktop.explorer.overview.color.{}", COLORS[2]));
        for ch in ["r", "o", "a", "d", "m", "a", "p"] {
            shell.key(ch);
        }
        shell.click(SAVE);
        assert!(!shell.contains("desktop.explorer.overview.create_form"));
        shell.update(|view, _, _| {
            assert!(
                view.state
                    .store
                    .views()
                    .tags
                    .iter()
                    .any(|tag| tag.definition.name == "roadmap")
            );
        });

        // Empty workspace also shows expanded form below header and passes narrow layout audit.
        let mut narrow_state = DesktopAppState::seed_showcase(ThemeMode::Dark, "2026-12-05");
        let tag_ids: Vec<_> = narrow_state
            .store
            .views()
            .tags
            .iter()
            .map(|t| t.definition.id.clone())
            .collect();
        for id in tag_ids {
            narrow_state.store.delete_tag(&id);
        }
        let narrow = ExplorerShell::open(420, 720, narrow_state);
        narrow.click(TAGS);
        narrow.click(CREATE);
        narrow.update(|_, window, _| {
            let frame = window.frame_snapshot();
            assert!(frame.elements.contains_key(CREATE));
            assert!(
                frame
                    .elements
                    .contains_key("desktop.explorer.overview.create_form")
            );
            let violations = ui::audit_frame_snapshot(frame);
            assert!(violations.is_empty(), "{violations:?}");
        });
        narrow.key("escape");
        assert!(!narrow.contains("desktop.explorer.overview.create_form"));

        // Collection prompt modal also stays inside narrow window without audit violations.
        narrow.click(COLLECTIONS);
        narrow.click(CREATE);
        narrow.update(|_, window, _| {
            let frame = window.frame_snapshot();
            assert!(frame.elements.contains_key(PROMPT));
            let violations = ui::audit_frame_snapshot(frame);
            assert!(violations.is_empty(), "{violations:?}");
        });
    }

    #[test]
    fn overview_rows_follow_open_mode_modifiers_middle_click_and_select_mode() {
        use ui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};

        #[derive(Clone, Copy, Debug)]
        enum Outcome {
            Active,
            NewTab,
            Split,
            Select,
        }

        let none = Modifiers::default();
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let cmd_alt = Modifiers {
            platform: true,
            alt: true,
            ..Default::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };

        for (nav, is_collection) in [(TAGS, false), (COLLECTIONS, true)] {
            for (width, readonly, button, modifiers, outcome) in [
                (1280, false, MouseButton::Left, none, Outcome::Active),
                (1280, false, MouseButton::Left, cmd, Outcome::NewTab),
                (1280, false, MouseButton::Left, ctrl, Outcome::NewTab),
                (1280, false, MouseButton::Left, alt, Outcome::Split),
                (1280, false, MouseButton::Left, cmd_alt, Outcome::Split),
                (600, false, MouseButton::Left, alt, Outcome::Active),
                (600, false, MouseButton::Left, cmd_alt, Outcome::Active),
                (1280, false, MouseButton::Middle, none, Outcome::NewTab),
                (1280, false, MouseButton::Left, shift, Outcome::Select),
                (1280, true, MouseButton::Left, shift, Outcome::Active),
            ] {
                let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
                if readonly {
                    state.store.sqlite_backing =
                        Some(crate::sqlite_loader::SqliteLazyBacking::new(
                            "overview-open-mode.affine",
                            "overview-open-mode",
                            0,
                        ));
                }
                let shell = ExplorerShell::open(width, 800, state);
                shell.click(nav);

                let row_id = "desktop.explorer.group.0";
                let target_route = shell.update(|view, window, _| {
                    let title = window.frame_snapshot().elements[row_id]
                        .text
                        .clone()
                        .unwrap();
                    if is_collection {
                        let id = view
                            .state
                            .store
                            .collections
                            .iter()
                            .find(|c| c.name == title)
                            .unwrap()
                            .id
                            .clone();
                        DesktopRoute::Collection(id)
                    } else {
                        let id = view
                            .state
                            .store
                            .views()
                            .tags
                            .iter()
                            .find(|t| t.definition.name == title)
                            .unwrap()
                            .definition
                            .id
                            .clone();
                        DesktopRoute::Tag(id)
                    }
                });
                let tabs_before = shell.update(|view, _, _| view.state.split.panes[0].tabs.len());

                let press = |button: MouseButton, modifiers: Modifiers| {
                    let center = shell.update(|_, window, _| {
                        let b = window.frame_snapshot().elements[row_id].bounds;
                        point(px(b.x + 24.0), px(b.y + b.height / 2.0))
                    });
                    shell
                        .window
                        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                            button,
                            position: center,
                            modifiers,
                            click_count: 1,
                            first_mouse: false,
                        }));
                    shell
                        .window
                        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                            button,
                            position: center,
                            modifiers,
                            click_count: 1,
                        }));
                    shell.window.request_frame();
                };

                let case =
                    format!("{nav} {width} ro={readonly} {button:?} {modifiers:?} -> {outcome:?}");
                press(button, modifiers);

                shell.update(|view, window, _| {
                    let split = &view.state.split;
                    match outcome {
                        Outcome::Active => {
                            assert_eq!(split.active().active_route(), &target_route, "{case}");
                            assert_eq!(split.panes.len(), 1, "{case}");
                            assert_eq!(split.panes[0].tabs.len(), tabs_before, "{case}");
                        }
                        Outcome::NewTab => {
                            assert_eq!(
                                split.active().active_route(),
                                &DesktopRoute::AllDocs,
                                "{case}"
                            );
                            assert_eq!(split.panes[0].tabs.len(), tabs_before + 1, "{case}");
                            assert_eq!(
                                &split.panes[0].tabs.last().unwrap().route,
                                &target_route,
                                "{case}"
                            );
                        }
                        Outcome::Split => {
                            assert_eq!(split.panes.len(), 2, "{case}");
                            assert_eq!(split.panes[1].active_route(), &target_route, "{case}");
                        }
                        Outcome::Select => {
                            assert_eq!(
                                split.active().active_route(),
                                &DesktopRoute::AllDocs,
                                "{case}"
                            );
                            assert_eq!(split.panes.len(), 1, "{case}");
                            assert_eq!(split.panes[0].tabs.len(), tabs_before, "{case}");
                            assert!(
                                window
                                    .frame_snapshot()
                                    .elements
                                    .contains_key("desktop.explorer.overview.selection"),
                                "{case}"
                            );
                        }
                    }
                });

                // While in select mode, primary and middle clicks on a row never navigate away.
                if matches!(outcome, Outcome::Select) {
                    press(MouseButton::Middle, none);
                    press(MouseButton::Left, cmd);
                    shell.update(|view, _, _| {
                        let split = &view.state.split;
                        assert_eq!(split.active().active_route(), &DesktopRoute::AllDocs);
                        assert_eq!(split.panes.len(), 1);
                        assert_eq!(split.panes[0].tabs.len(), tabs_before);
                    });
                }
            }
        }
    }

    #[test]
    fn tag_inline_edit_omits_duplicate_lead_dot_and_palette_aligns_start() {
        let first_swatch = format!("desktop.explorer.overview.color.{}", COLORS[0]);
        let last_swatch = format!(
            "desktop.explorer.overview.color.{}",
            COLORS[COLORS.len() - 1]
        );
        let shell = showcase(ThemeMode::Light);
        shell.click(TAGS);

        // Inline tag edit omits the row's lead dot and aligns the palette to the trigger's start.
        shell.click("desktop.explorer.overview.edit.architecture");
        shell.click("desktop.explorer.overview.palette");
        shell.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let row = frame.elements["desktop.explorer.group.0"].bounds;
            let trigger = frame.elements["desktop.explorer.overview.palette"].bounds;
            let first = frame.elements[first_swatch.as_str()].bounds;
            let last = frame.elements[last_swatch.as_str()].bounds;
            assert!(
                (trigger.width - 30.0).abs() <= 0.5 && (trigger.height - 28.0).abs() <= 0.5,
                "inline color trigger should match 30x28 button, got {trigger:?}"
            );
            assert!(
                trigger.x <= row.x + 10.0,
                "inline edit must not render a duplicate lead dot before palette trigger: row={row:?}, trigger={trigger:?}"
            );
            assert!(
                first.x >= trigger.x && first.x <= trigger.x + 16.0,
                "inline tag palette must align to trigger start (not overflow left over sidebar): trigger={trigger:?}, first={first:?}"
            );
            assert!(
                last.x + last.width <= 1280.0 && first.y >= trigger.y + trigger.height,
                "inline tag palette out of bounds: trigger={trigger:?}, first={first:?}, last={last:?}"
            );
            let violations = ui::audit_frame_snapshot(frame);
            assert!(violations.is_empty(), "{violations:?}");
        });
        shell.click(&format!("desktop.explorer.overview.color.{}", COLORS[4]));
        shell.click(SAVE);
        shell.update(|view, _, _| {
            let views = view.state.store.views();
            let tag = &views
                .tag("architecture")
                .expect("architecture tag")
                .definition;
            assert_eq!(tag.color, COLORS[4]);
        });

        // New tag palette also aligns to the trigger's start and stays right of the sidebar.
        shell.click(CREATE);
        shell.click("desktop.explorer.overview.palette");
        shell.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let trigger = frame.elements["desktop.explorer.overview.palette"].bounds;
            let first = frame.elements[first_swatch.as_str()].bounds;
            let last = frame.elements[last_swatch.as_str()].bounds;
            assert!(
                first.x >= trigger.x && first.x <= trigger.x + 16.0,
                "new tag palette must align to trigger start: trigger={trigger:?}, first={first:?}"
            );
            assert!(
                last.x + last.width <= 1280.0 && first.y >= trigger.y + trigger.height,
                "new tag palette out of bounds: trigger={trigger:?}, first={first:?}, last={last:?}"
            );
            let violations = ui::audit_frame_snapshot(frame);
            assert!(violations.is_empty(), "{violations:?}");
        });
        shell.key("escape");
        shell.key("escape");

        // Right-side row action menu keeps end alignment.
        shell.click("desktop.explorer.overview.more.architecture");
        shell.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let more = frame.elements["desktop.explorer.overview.more.architecture"].bounds;
            let delete = frame.elements["desktop.explorer.overview.menu.delete"].bounds;
            assert!(
                delete.x < more.x && delete.x + delete.width <= more.x + more.width + 1.0,
                "row menu must stay end-aligned to more button: more={more:?}, delete={delete:?}"
            );
        });
        shell.key("escape");

        // Collections rename still uses modal prompt and keeps row lead icon intact.
        shell.click(COLLECTIONS);
        shell.click("desktop.explorer.overview.edit.col-rust-core");
        assert!(shell.contains(PROMPT));
        shell.key("escape");

        // Narrow window clamps palette inside viewport for both create and inline edit.
        let narrow = ExplorerShell::open(
            420,
            720,
            DesktopAppState::seed_showcase(ThemeMode::Dark, "2026-12-05"),
        );
        narrow.click(TAGS);
        narrow.click(CREATE);
        narrow.click("desktop.explorer.overview.palette");
        narrow.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let first = frame.elements[first_swatch.as_str()].bounds;
            let last = frame.elements[last_swatch.as_str()].bounds;
            assert!(
                first.x >= 0.0 && last.x + last.width <= 420.0,
                "narrow create palette clipped: first={first:?}, last={last:?}"
            );
            let violations = ui::audit_frame_snapshot(frame);
            assert!(violations.is_empty(), "{violations:?}");
        });
        narrow.key("escape");
        narrow.key("escape");

        narrow.click("desktop.explorer.overview.edit.architecture");
        narrow.click("desktop.explorer.overview.palette");
        narrow.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let first = frame.elements[first_swatch.as_str()].bounds;
            let last = frame.elements[last_swatch.as_str()].bounds;
            assert!(
                first.x >= 0.0 && last.x + last.width <= 420.0,
                "narrow inline palette clipped: first={first:?}, last={last:?}"
            );
            let violations = ui::audit_frame_snapshot(frame);
            assert!(violations.is_empty(), "{violations:?}");
        });
    }
}
